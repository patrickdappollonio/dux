// The tab strip with one tab that needs you and one whose last turn failed, the
// first tab still the active one.
const {
  agents,
  api,
  boxOf,
  clearToasts,
  expectNoCover,
  expectPanePainted,
  expectVisible,
  expectVisibleText,
  get,
  goto,
  setFixture,
  sleep,
  takeOver,
} = require("../lib.js")

// A tab's process reads its fixture when it starts, so the tab is stopped and
// started again with the fixture set for it. A provider, when given, is the one
// the tab runs from then on.
async function restartTab(sessionId, tabId, fixture, provider) {
  await setFixture(fixture)
  await api("POST", `/api/v1/sessions/${sessionId}/tabs/${tabId}/stop`)
  await sleep(1500)
  if (provider) await api("PATCH", `/api/v1/sessions/${sessionId}/tabs/${tabId}`, { provider })
  await api("POST", `/api/v1/sessions/${sessionId}/tabs/${tabId}/start`)
  await sleep(2500)
}

module.exports = {
  file: "agent-tabs-strip-attention.png",
  viewport: "desktop",
  async shoot(page, { after }) {
    const by = await agents()
    const session = by["refactor-cache"]
    const [, second, third] = session.tabs
    // The two tabs run the stand-in provider for the shot: the CLIs they have
    // are real ones that report nothing here, or know the conversation a report
    // must name. Both are put back when the shot is over, so the scenes after
    // this one find the workspace the seed describes.
    after(async () => {
      await restartTab(session.id, second.id, "working", second.provider)
      await restartTab(session.id, third.id, "working", third.provider)
      await setFixture("working")
    })
    // A permission request stays until it is answered, so looking at the agent
    // cannot clear it; the failed turn keeps its dot until the agent is looked at.
    await restartTab(session.id, second.id, "blocked", "fake")
    await restartTab(session.id, third.id, "failed", "fake")
    await setFixture("working")
    const now = (await get("/api/v1/sessions")).find((s) => s.id === session.id)
    if (!now.tabs[1].needs_attention || !now.tabs[2].turn_failed) {
      throw new Error(
        `agent-tabs-strip-attention: the second tab needs_attention is ${now.tabs[1].needs_attention} and the third tab's turn_failed is ${now.tabs[2].turn_failed}`,
      )
    }
    await goto(page, `#/agent/${session.id}`)
    await takeOver(page)
    await page.evaluate(() => {
      const strip = document.querySelector('[aria-label="New agent tab"]').closest("[data-toast-clear]")
      strip.querySelector('[role="tab"]').click()
    })
    await sleep(700)
    await clearToasts(page)
    await expectNoCover(page)
    await expectPanePainted(page)
    await expectVisibleText(page, "claude", { what: "the claude tab pill" })
    await expectVisibleText(page, "fake", { what: "the stand-in provider's tab pill" })
    await expectVisible(page, '[role="tab"] [aria-label="Needs attention"]', "the dot on the tab that needs you")
    await expectVisible(page, '[role="tab"] [aria-label="Failed"]', "the dot on the tab that failed")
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
