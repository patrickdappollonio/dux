// The tab strip above an agent's terminal, one pill per provider tab.
const {
  agents,
  boxOf,
  clearToasts,
  expectNoCover,
  expectPanePainted,
  expectVisible,
  expectVisibleText,
  goto,
  sleep,
  takeOver,
} = require("../lib.js")

module.exports = {
  file: "agent-tabs-strip.png",
  viewport: "desktop",
  async shoot(page) {
    const by = await agents()
    await goto(page, `#/agent/${by["refactor-cache"].id}`)
    await takeOver(page)
    // The caption says the first tab is the active one, but the agent opens on
    // whichever tab was active last, so choose it and check it took.
    await page.evaluate(() => {
      const strip = document.querySelector('[aria-label="New agent tab"]').closest("[data-toast-clear]")
      strip.querySelector('[role="tab"]').click()
    })
    await sleep(700)
    const pills = await page.evaluate(() => {
      const strip = document.querySelector('[aria-label="New agent tab"]').closest("[data-toast-clear]")
      return [...strip.querySelectorAll('[role="tab"]')].map((el) => ({
        text: (el.textContent || "").trim(),
        selected: el.getAttribute("aria-selected") === "true",
      }))
    })
    if (!pills[0]?.selected || pills.slice(1).some((p) => p.selected)) {
      throw new Error(`the first tab is not the only active one: ${JSON.stringify(pills)}`)
    }
    await clearToasts(page)
    // The three pills the caption counts, the plus button beside them, and a
    // terminal underneath with something on it.
    await expectNoCover(page)
    await expectPanePainted(page)
    await expectVisibleText(page, "claude", { what: "the claude tab pill" })
    await expectVisibleText(page, "codex", { what: "the codex tab pill" })
    await expectVisibleText(page, "opencode", { what: "the opencode tab pill" })
    await expectVisible(page, '[aria-label="New agent tab"]', "the new-tab button")
    // The strip's own container gives the vertical band; its right edge is all
    // trailing space, so the crop ends just past the provider chevron.
    const strip = await page.evaluate(() => {
      const el = document.querySelector('[aria-label="New agent tab"]').closest("[data-toast-clear]")
      const b = el.getBoundingClientRect()
      return { x: b.x, y: b.y, height: b.height }
    })
    const chevron = await boxOf(page, ['[aria-label="Choose provider for the new agent tab"]'])
    const x = Math.max(0, Math.round(strip.x - 6))
    const y = Math.max(0, Math.round(strip.y - 8))
    return {
      x,
      y,
      width: Math.round(chevron.x + chevron.width + 10 - x),
      height: Math.round(strip.height + 16),
    }
  },
}
