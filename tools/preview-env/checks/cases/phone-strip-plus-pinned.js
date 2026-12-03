// On a phone, a strip whose tabs are wider than it keeps its + at the right end,
// in view without scrolling, while the tabs scroll beside it: the last tab can
// be brought fully into view without sliding under the +.
const { addTab, closeAddedTabsAfter, standaloneRow, stripWith } = require("../terminalRows.js")

// Where the + of the strip labelled `listLabel` is, the viewport's width, and
// where the last tab ends once it has been scrolled into view.
const measure = (page, listLabel, plusName) =>
  page.evaluate(
    (listLabel, plusName) => {
      const list = [...document.querySelectorAll('[role="tablist"]')].find(
        (l) => l.getAttribute("aria-label") === listLabel && l.getBoundingClientRect().width > 0,
      )
      if (!list) return null
      const strip = list.closest("[data-toast-clear]")
      const plus = [...strip.querySelectorAll("button")].find((b) => b.getAttribute("aria-label") === plusName)
      if (!plus) return null
      const tabs = [...list.querySelectorAll('[role="tab"]')]
      const last = tabs[tabs.length - 1]
      // Where the + is before anything is scrolled: it is the question.
      const before = plus.getBoundingClientRect()
      last.scrollIntoView({ inline: "nearest", block: "nearest", behavior: "instant" })
      const p = plus.getBoundingClientRect()
      const l = last.getBoundingClientRect()
      return {
        tabs: tabs.length,
        overflows: list.scrollWidth > strip.clientWidth - plus.getBoundingClientRect().width,
        plusLeft: p.left,
        plusRight: before.right,
        viewport: document.documentElement.clientWidth,
        lastRight: l.right,
        lastLeft: l.left,
      }
    },
    listLabel,
    plusName,
  )

// Every control after the pills of the strip labelled `listLabel` whose name is
// `names`, with where it ends; a name with no control on screen is null.
const controlsAt = (page, listLabel, names) =>
  page.evaluate(
    (listLabel, names) => {
      const list = [...document.querySelectorAll('[role="tablist"]')].find(
        (l) => l.getAttribute("aria-label") === listLabel && l.getBoundingClientRect().width > 0,
      )
      if (!list) return null
      const buttons = [...list.closest("[data-toast-clear]").querySelectorAll("button")]
      return names.map((name) => {
        const b = buttons.find((x) => x.getAttribute("aria-label") === name)
        if (!b) return null
        const r = b.getBoundingClientRect()
        return { name, left: r.left, right: r.right, viewport: document.documentElement.clientWidth }
      })
    },
    listLabel,
    names,
  )

module.exports = {
  protects:
    "On a phone, a terminal row with three tabs and an agent with three tabs keep the + in view at the strip's right end without scrolling, and the last tab, scrolled into view, ends before the +; the agent strip's provider arrow is in view too.",
  async run(ctx, H) {
    const agent = await H.agentId("refactor-cache")
    const { rowId, hash } = await standaloneRow(H)
    await closeAddedTabsAfter(ctx, H, rowId)
    await addTab(H, rowId)
    await addTab(H, rowId)

    const dev = await H.device(ctx, "phone")
    await H.goto(dev, hash, {
      ready: () => document.querySelector('[data-testid="terminal-container"]') !== null,
      what: "the terminal screen to load",
    })
    await H.drive(dev)
    await stripWith(H, dev.page, 3, "the terminal row's strip to show its three tabs")
    const row = await measure(dev.page, "Terminals", "New terminal tab")
    H.expect(row !== null, "the terminal row's strip and its New terminal tab button should be on screen; they are not")
    H.expect(row.overflows, "three tabs should be wider than a phone's strip for this check to mean anything; they fit")
    H.expect(
      row.plusRight <= row.viewport,
      `the New terminal tab button should be inside the ${row.viewport}px screen without scrolling; it ends at ${Math.round(row.plusRight)}`,
    )
    H.expect(
      row.lastRight <= row.plusLeft && row.lastLeft >= 0,
      `the last tab, scrolled into view, should end at ${Math.round(row.plusLeft)} or before, where the + starts; it spans ${Math.round(row.lastLeft)} to ${Math.round(row.lastRight)}`,
    )

    await H.goto(dev, H.agentHash(agent))
    const found = await H.until(async () => {
      const m = await measure(dev.page, "Agent tabs", "New agent tab").catch(() => null)
      return m && m.tabs === 3 ? m : null
    }, "the agent's strip to show its three tabs")
    H.expect(
      found.plusRight <= found.viewport,
      `the agent strip's + should be inside the ${found.viewport}px screen without scrolling; it ends at ${Math.round(found.plusRight)}`,
    )
    H.expect(
      found.lastRight <= found.plusLeft && found.lastLeft >= 0,
      `the agent's last tab, scrolled into view, should end at ${Math.round(found.plusLeft)} or before; it spans ${Math.round(found.lastLeft)} to ${Math.round(found.lastRight)}`,
    )

    const arrow = await controlsAt(dev.page, "Agent tabs", ["Choose provider for the new agent tab"])
    H.expect(
      arrow !== null && arrow[0] !== null,
      "the agent strip's Choose provider for the new agent tab button should be on screen; it is not",
    )
    H.expect(
      arrow[0].right <= arrow[0].viewport && arrow[0].left >= 0,
      `the agent strip's provider arrow should be inside the ${arrow[0].viewport}px screen without scrolling; it spans ${Math.round(arrow[0].left)} to ${Math.round(arrow[0].right)}`,
    )
  },
}
