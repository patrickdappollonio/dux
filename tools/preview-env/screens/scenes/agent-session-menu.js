// The sidebar row's own actions menu, which is where every per-agent action
// lives.
const {
  agents,
  boxOf,
  clearToasts,
  expectMenuOpen,
  expectNoCover,
  expectPanePainted,
  goto,
  sleep,
  steadyBox,
  takeOver,
} = require("../lib.js")

module.exports = {
  file: "agent-session-menu.png",
  viewport: "desktop",
  // The menu with every group is taller than the default window, so the window
  // is taller for this picture.
  height: 1040,
  async shoot(page) {
    const by = await agents()
    await goto(page, `#/agent/${by["fix-login-redirect"].id}`)
    await takeOver(page)
    await clearToasts(page)
    // The pane header carries a Session actions button too, so the row's is
    // picked by position (inside the sidebar) as well as by the row's own text.
    const opened = await page.evaluate(() => {
      const btn = [...document.querySelectorAll('[aria-label="Session actions"]')].find((b) => {
        if (b.getBoundingClientRect().x > 500) return false
        return /fix-login-redirect/.test(b.parentElement?.parentElement?.textContent || "")
      })
      if (!btn) return false
      btn.click()
      return true
    })
    if (!opened) throw new Error("no sidebar row menu for fix-login-redirect")
    await sleep(900)
    // A click that lands wrong opens nothing, or opens the menu and lets it
    // close again; either way the crop below still finds something to frame.
    await expectNoCover(page)
    await expectPanePainted(page)
    await expectMenuOpen(page, "Attach a file")
    // Framed on the menu itself rather than to the bottom of the window: the row
    // it belongs to can be anywhere in the sidebar, and a menu near the bottom
    // opens upwards, so the menu's own extent is the only stable frame. The
    // sidebar comes along because the crop starts at the window's left edge.
    //
    // Measured once it has stopped moving: the menu re-positions itself about a
    // second after it opens, so a rect read earlier frames the wrong box.
    const menu = await steadyBox(() => boxOf(page, ['[role="menu"]'], 0, { width: 1440, height: 1040 }), {
      what: "the row's actions menu",
    })
    // From the top of the window: the menu is as tall as the window now, so the
    // header above it is part of the frame.
    const y = 0
    return {
      x: 0,
      y,
      width: Math.min(1440, Math.round(menu.x + menu.width + 12)),
      height: Math.min(1040 - y, Math.round(menu.y + menu.height + 12 - y)),
    }
  },
}
