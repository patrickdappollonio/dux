// A button in a strip fits the strip and matches its neighbours: each control
// of the editor's status strip is no taller than the strip and ends on screen,
// and the buttons of an agent's pane header share one height, on a computer, a
// phone, a computer-width window under a finger and a phone-width window with
// a mouse (the pane header only where the computer layout draws it).
const { AGENT } = require("../dialogs.js")
const { eachDevice, phoneLayout } = require("../buttons.js")

const EDITOR_AGENT = "add-rate-limits"
const FILE = "README.md"

// The editor's status strip, the lowest box holding both its path and its
// encoding, and every button in it.
function statusStrip() {
  const shown = (b) => b.getBoundingClientRect().width > 0
  const buttons = [...document.querySelectorAll("button")].filter(shown)
  const path = buttons.find((b) => /^Copy path /.test(window.__checkNameOf(b)))
  const encoding = buttons.find((b) => /^File encoding: /.test(window.__checkNameOf(b)))
  if (!path || !encoding) return { ok: false, seen: `path ${path ? "found" : "missing"}, encoding ${encoding ? "found" : "missing"}` }
  let strip = path.parentElement
  while (strip && !strip.contains(encoding)) strip = strip.parentElement
  const s = strip.getBoundingClientRect()
  return {
    strip: { top: s.top, bottom: s.bottom, height: s.height },
    screen: innerHeight,
    controls: [...strip.querySelectorAll("button")].filter(shown).map((b) => {
      const r = b.getBoundingClientRect()
      return { name: window.__checkNameOf(b), top: r.top, bottom: r.bottom, height: r.height }
    }),
  }
}

// The buttons of the pane header the agent's own ⋯ sits in.
function paneHeader() {
  const menu = [...document.querySelectorAll("button")]
    .filter((b) => window.__checkNameOf(b) === "Session actions" && b.getBoundingClientRect().width > 0)
    .at(-1)
  const header = menu && menu.closest("header")
  if (!header) return { ok: false, seen: "no pane header around the agent's ⋯" }
  return [...header.querySelectorAll("button")]
    .filter((b) => b.getBoundingClientRect().width > 0)
    .map((b) => ({ name: window.__checkNameOf(b), height: b.getBoundingClientRect().height }))
}

const px = (n) => `${Math.round(n * 10) / 10}px`

module.exports = {
  protects:
    "Each control of the editor's status strip is no taller than the strip and ends on screen, and the buttons of an agent's pane header share one height, on a computer, a phone, a computer-width window under a finger and a phone-width window with a mouse.",
  async run(ctx, H) {
    const editorAgent = await H.agentId(EDITOR_AGENT)
    const agent = await H.agentId(AGENT)
    await eachDevice(ctx, H, async (dev) => {
      await H.openEditor(dev, editorAgent)
      await H.press(dev, { name: `^${FILE}$`, selector: "button" })
      const at = await H.waitFor(dev.page, statusStrip, `the status strip of ${FILE}`, { timeout: 10000 })
      for (const c of at.controls) {
        H.expect(
          c.top >= at.strip.top - 0.5 && c.bottom <= at.strip.bottom + 0.5,
          `on ${dev.what}, the status strip's "${c.name}" (${px(c.height)}, ${px(c.top)} to ${px(c.bottom)}) should sit inside the strip (${px(at.strip.height)}, ${px(at.strip.top)} to ${px(at.strip.bottom)})`,
        )
        H.expect(
          c.bottom <= at.screen + 0.5,
          `on ${dev.what}, the status strip's "${c.name}" should end on screen (${px(at.screen)}); it ends at ${px(c.bottom)}`,
        )
      }

      if (await phoneLayout(dev)) return
      await H.goto(dev, H.agentHash(agent))
      await H.drive(dev)
      const header = await H.waitFor(dev.page, paneHeader, "the agent's pane header")
      H.expect(
        header.length >= 2 && header.every((b) => H.near(b.height, header[0].height, 0.5)),
        `on ${dev.what}, the pane header's buttons should share one height; they measure ${header.map((b) => `${b.name} ${px(b.height)}`).join(", ")}`,
      )
    })
  },
}
