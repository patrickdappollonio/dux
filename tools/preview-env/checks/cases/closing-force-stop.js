// A terminal tab whose shell ignores the signals a close sends stays in its
// row's strip as Closing; picking it shows its card in the row's pane, the pane
// header's menu leads its terminal actions with Force stop…, then the row's
// Close…, after any header controls folded into it, and offers no editor, its pill's menu
// holds Force stop… alone, which asks first with Cancel focused, and confirming
// stops it so its pill leaves and the view lands on the row's other tab. The
// row gets its second tab through the API, and the undo is registered before
// it is made.
const { addTab, closeAddedTabsAfter, standaloneRow, stripWith } = require("../terminalRows.js")

// The shell leaves this file once it ignores the signals, so the close waits
// for the shell itself and not for a pause.
const TRAPPED = "/tmp/closing-force-stop-trapped"
const STUBBORN = `trap '' HUP TERM INT; touch ${TRAPPED}`

module.exports = {
  protects:
    "On a computer, a terminal tab closed from elsewhere whose shell ignores the close shows as Closing in its row's strip, picking it shows its closing card in the row's pane with no terminal screen, the pane header's menu offers Force stop… before any other terminal action and the row's Close… right after it, and no editor, its pill's menu offers Force stop… alone, the confirmation opens on Cancel, and Force-stop removes it and lands on the row's other tab.",
  async run(ctx, H) {
    const { rowId, hash, first } = await standaloneRow(H)
    // Clean-ups run newest first, so this force-stop runs after the polite
    // close of the added tab, which its shell ignores when the check stopped
    // before its own force-stop.
    ctx.after(async () => {
      const left = (await H.lib.get("/api/v1/workspace")).closing_terminals || []
      for (const t of left.filter((c) => c.row && c.row.id === rowId)) {
        await H.lib.api("DELETE", `/api/v1/terminals/${t.id}?force_stop=true&force_connected=true`).catch(() => {})
      }
    })
    await closeAddedTabsAfter(ctx, H, rowId)
    await addTab(H, rowId)
    const second = (await H.lib.get("/api/v1/terminals")).find(
      (t) => t.row && t.row.id === rowId && t.id !== first,
    )
    H.expect(second, "the row should hold the tab just added; it does not")

    // Make the new tab's shell ignore the close, then go back to the first tab
    // so the close below is one from elsewhere that leaves the view where it is.
    H.lib.containerSh(`rm -f ${TRAPPED}`)
    ctx.after(async () => H.lib.containerSh(`rm -f ${TRAPPED}`))
    const dev = await H.device(ctx, "computer")
    await H.goto(dev, `#/terminal/${second.id}`)
    await H.drive(dev)
    await dev.page.keyboard.type(`${STUBBORN}\n`)
    await H.until(
      async () => H.lib.containerSh(`test -f ${TRAPPED} && echo trapped || true`).trim() === "trapped",
      "the new tab's shell to ignore the signals a close sends",
    )
    await H.goto(dev, hash)
    await H.drive(dev)
    // This page drives the row, so the close from elsewhere goes ahead over it.
    await H.lib.api("DELETE", `/api/v1/terminals/${second.id}?force_connected=true`)

    // The strip shows both tabs before the close reaches the page too, so it is
    // read until the closed one's pill changes.
    let pills = []
    await H.until(async () => {
      pills = await stripWith(H, dev.page, 2, "the strip to show the open tab and the closing one")
      return pills.some((p) => /Closing$/.test(p.text)) || null
    }, "the closed tab's pill to read Closing").catch(() => {})
    H.expect(
      pills.some((p) => /Closing$/.test(p.text)),
      `the closed tab should read Closing in the strip; the pills read ${pills.map((p) => `"${p.text}"`).join(", ")}`,
    )

    // Picking the closing pill shows its card where the row's screen was.
    await dev.page.click("[data-closing-pill]")
    await H.waitFor(
      dev.page,
      () => {
        const pill = document.querySelector("[data-closing-pill]")
        const card = document.body.innerText.includes("is closing: dux is waiting for its shell to exit.")
        const ok = pill?.getAttribute("aria-selected") === "true" && card && !document.querySelector(".xterm")
        return ok || { ok: false, seen: `pill selected ${pill?.getAttribute("aria-selected")}, card ${card}` }
      },
      "the closing tab's card in the row's pane, its pill selected and no terminal screen",
    )

    // The pane header's menu offers what can be done to the closing tab: Force
    // stop… before the row's Close…, which closes the open tab and force-stops
    // this one, and no editor, which a closing terminal cannot root. Header
    // controls folded into the menu on a narrow header come before both.
    const visibleItems = () =>
      dev.page.evaluate(() =>
        [...document.querySelectorAll('[role="menuitem"]')]
          .filter((el) => el.getBoundingClientRect().width > 0)
          .map((el) => (el.textContent || "").trim()),
      )
    await H.press(dev, {
      name: "^Terminal actions$",
      selector: "button",
      within: "header:has([data-testid=changes-pane-spacer])",
    })
    const paneItems = await visibleItems()
    const forceAt = paneItems.indexOf("Force stop…")
    H.expect(
      forceAt >= 0 &&
        !paneItems.slice(0, forceAt).some((i) => /^Close/.test(i)) &&
        paneItems[forceAt + 1] === "Close…" &&
        !paneItems.some((i) => /editor/i.test(i)),
      `the pane header's menu should offer Force stop…, then the row's Close…, and no editor; it holds ${paneItems.map((i) => `"${i}"`).join(", ")}`,
    )
    await dev.page.keyboard.press("Escape")

    // The pill's ⋯ shows while the pointer is on the pill, as a person's is.
    await H.hover(dev, { name: "Closing", selector: "[data-closing-pill]" })
    await H.press(dev, { name: "^Terminal actions$", selector: "button", within: "[data-closing-pill]" })
    const items = await visibleItems()
    H.expect(
      items.length === 1 && items[0] === "Force stop…",
      `the closing tab's menu should hold Force stop… alone; it holds ${items.map((i) => `"${i}"`).join(", ")}`,
    )
    await H.press(dev, { name: "^Force stop…$", selector: "[role=menuitem]" })
    const d = await H.waitForDialog(dev, "^Force-stop .+\\?$")
    const focus = await H.focused(dev.page)
    H.expect(
      focus.name === "Cancel" && !focus.typed,
      `the "${d.name}" dialog should open with focus on its Cancel button; focus is on ${focus.what}`,
    )
    await H.press(dev, { name: "^Force-stop$", selector: "button", within: H.DIALOG })
    await H.waitForNoDialog(dev, "the force-stop dialog once the tab has stopped")

    await stripWith(H, dev.page, 1, "the strip to drop the force-stopped tab")
    await H.waitFor(
      dev.page,
      (hash) => location.hash === hash || { ok: false, seen: location.hash },
      "the view to land on the row's other tab once the closing one is gone",
      { arg: hash },
    )
    const closing = (await H.lib.get("/api/v1/workspace")).closing_terminals || []
    H.expect(
      !closing.some((c) => c.id === second.id),
      "after Force-stop the server should no longer list the tab as closing",
    )
  },
}
