// A middle click on an agent's tab asks "Close tab?" and does nothing more, so
// Cancel leaves both tabs, in the order they had. The agent gets a second tab
// through the API, and the undo is registered before it is made.
const AGENT = "polish-onboarding"
const ADDED = "codex"

// The strip's pills left to right, each by its label and where its middle is
// on screen.
const pills = (page) =>
  page.evaluate(() => {
    return [...document.querySelectorAll('[role="tab"]')]
      .map((el) => {
        const r = el.getBoundingClientRect()
        return { text: (el.textContent || "").trim(), x: r.x + r.width / 2, y: r.y + r.height / 2, w: r.width }
      })
      .filter((p) => p.w > 0)
  })

module.exports = {
  protects:
    "On a computer, a real middle-button click on a tab of an agent with two tabs opens the Close tab confirmation, and after Cancel both tabs are still there in the same order.",
  async run(ctx, H) {
    const id = await H.agentId(AGENT)
    const own = (await H.lib.get(`/api/v1/sessions`)).find((s) => s.id === id).tabs.map((t) => t.id)
    ctx.after(async () => {
      const now = (await H.lib.get(`/api/v1/sessions`)).find((s) => s.id === id)
      for (const t of now.tabs) {
        if (own.includes(t.id)) continue
        await H.lib.api("DELETE", `/api/v1/sessions/${id}/tabs/${t.id}?force_connected=true`).catch(() => {})
      }
    })
    await H.lib.api("POST", `/api/v1/sessions/${id}/tabs`, { provider: ADDED })

    const dev = await H.device(ctx, "computer")
    await H.goto(dev, H.agentHash(id))
    await H.drive(dev)
    const before = await H.until(async () => {
      const found = await pills(dev.page)
      return found.length === 2 ? found : null
    }, `${AGENT}'s tab strip to show its two tabs`)

    const target = before[1]
    await dev.page.mouse.click(target.x, target.y, { button: "middle" })
    await H.waitForDialog(dev, "^Close tab\\?$")
    await H.press(dev, { name: "^Cancel$", selector: "button", within: H.DIALOG })
    await H.waitForNoDialog(dev, "the Close tab dialog on Cancel")

    const after = (await pills(dev.page)).map((p) => p.text)
    H.expect(
      JSON.stringify(after) === JSON.stringify(before.map((p) => p.text)),
      `after Cancel on the Close tab dialog ${AGENT} should still show its tabs as ${before.map((p) => p.text).join(", ")}; it shows ${after.join(", ") || "none"}`,
    )
  },
}
