// The browser half of the introduction's pair: the same workspace the terminal
// UI shot shows, three agents working and three idle.
const {
  agents,
  clearToasts,
  displayOrder,
  expectNoCover,
  expectPanePainted,
  expectRows,
  expectStateWord,
  freshen,
  goto,
  sleep,
  takeOver,
} = require("../lib.js")

module.exports = {
  file: "web-two-front-ends.png",
  viewport: "desktop",
  staging: "twin",
  async shoot(page) {
    const by = await agents()
    await freshen(by["add-rate-limits"].id, 0)
    await goto(page, `#/agent/${by["add-rate-limits"].id}`)
    await takeOver(page)
    await sleep(2500)
    await clearToasts(page)
    // The six rows the caption counts and the one whose pane is on screen: the
    // active-first sort puts idle agents last, and the pinned order comes from it.
    await expectNoCover(page)
    await expectPanePainted(page)
    await expectRows(page, displayOrder("twin"))
    await expectStateWord(page, "add-rate-limits", "Working")
    return { x: 0, y: 0, width: 1440, height: 900 }
  },
}
