// On a computer, the dock strip under an agent with two terminals keeps its +
// and its layout controls inside the strip, the layout controls to the right of
// the +.

const AGENT = "refactor-cache"

// The dock strip's box, its + and its other controls, with where each one is.
const dockControls = (page) =>
  page.evaluate(() => {
    const strip = [...document.querySelectorAll('[data-testid="dock-strip"]')].find((s) => s.getBoundingClientRect().width > 0)
    if (!strip) return null
    const box = (el) => {
      const r = el.getBoundingClientRect()
      return { left: r.left, right: r.right }
    }
    const buttons = [...strip.querySelectorAll("button")].filter((b) => !b.closest('[role="tablist"]'))
    return {
      strip: box(strip),
      plus: buttons.filter((b) => b.getAttribute("aria-label") === "New terminal tab").map(box)[0] || null,
      layout: buttons.filter((b) => b.getAttribute("aria-label") !== "New terminal tab").map(box),
    }
  })

module.exports = {
  protects:
    "On a computer, the dock strip under an agent with two terminals keeps its + and its layout controls inside the strip, the layout controls to the right of the +.",
  async run(ctx, H) {
    const agent = await H.agentId(AGENT)
    // Registered before the first terminal is made, so an interrupt puts them away.
    ctx.after(async () => {
      const terminals = (await H.lib.get("/api/v1/workspace")).terminals || []
      for (const t of terminals) {
        if (t.owner.kind !== "session" || t.owner.session_id !== agent) continue
        await H.lib.api("DELETE", `/api/v1/sessions/${agent}/terminals/${t.id}?force_connected=true`).catch(() => {})
      }
    })
    await H.lib.api("POST", `/api/v1/sessions/${agent}/terminals`)
    await H.lib.api("POST", `/api/v1/sessions/${agent}/terminals`)

    const dev = await H.device(ctx, "computer")
    await H.goto(dev, H.agentHash(agent))
    await H.drive(dev)
    const found = await H.until(async () => {
      const m = await dockControls(dev.page).catch(() => null)
      return m && m.plus ? m : null
    }, "the agent's dock strip to show its New terminal tab button")
    H.expect(
      found.plus.left >= found.strip.left && found.plus.right <= found.strip.right,
      `the dock strip's + should be inside the strip (${Math.round(found.strip.left)} to ${Math.round(found.strip.right)}); it spans ${Math.round(found.plus.left)} to ${Math.round(found.plus.right)}`,
    )
    H.expect(found.layout.length > 0, "the dock strip should carry layout controls beside its +; it has none")
    for (const c of found.layout) {
      H.expect(
        c.left >= found.plus.right && c.right <= found.strip.right,
        `each layout control should sit right of the + (${Math.round(found.plus.right)}) and inside the strip (to ${Math.round(found.strip.right)}); one spans ${Math.round(c.left)} to ${Math.round(c.right)}`,
      )
    }
  },
}
