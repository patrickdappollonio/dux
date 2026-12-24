// The select-text mode on a phone: its entry in the pane's menu, the notice that
// output is paused, output held until Done and then written in order, a press in
// the message box leaving the mode, and the entry absent where it cannot work: on
// a computer with no touch, and on a pane a device only watches.
const S = require("../selectText.js")

const UP = "/tmp/select-mode-up"
const GO = "/tmp/select-mode-go"
const DONE = "/tmp/select-mode-done"
const NOTICE = /Output is paused while you select text/
// The program prints its first line, waits for GO, then prints two more lines,
// all from the fifth row down so the pane's flap is clear of them.
const PROGRAM = String.raw`printf '\033[2J\033[5;1H'; printf 'FIRST-LINE\n'; touch ${UP}; while [ ! -e ${GO} ]; do sleep 0.1; done; printf 'SECOND-LINE\nTHIRD-LINE\n'; touch ${DONE}`
const LINES = ["FIRST-LINE", "SECOND-LINE", "THIRD-LINE"]

// How many cells of ink the terminal draws on screen rows 4 to 7 (the rows the
// program prints on), past the first cell, which a cursor may fill.
function inkByRow(page, boxes, rowHeights) {
  return page.evaluate(
    async ({ boxes, rows, shotB64 }) => {
      const bytes = Uint8Array.from(atob(shotB64), (c) => c.charCodeAt(0))
      const bitmap = await createImageBitmap(new Blob([bytes], { type: "image/png" }))
      const canvas = new OffscreenCanvas(bitmap.width, bitmap.height)
      const g = canvas.getContext("2d", { willReadFrequently: true })
      g.drawImage(bitmap, 0, 0)
      const ratio = bitmap.width / boxes.innerWidth
      const out = {}
      for (const row of rows) {
        const top = Math.round((boxes.top + row * boxes.cellH) * ratio)
        const bottom = Math.round((boxes.top + (row + 1) * boxes.cellH) * ratio)
        const left = Math.round((boxes.left + boxes.cellW * 2) * ratio)
        const data = g.getImageData(left, top, bitmap.width - left, bottom - top).data
        let ink = 0
        for (let i = 0; i < data.length; i += 4) if (data[i] + data[i + 1] + data[i + 2] > 300) ink++
        out[row] = ink
      }
      return out
    },
    { boxes, rows: rowHeights.rows, shotB64: rowHeights.shot },
  )
}

const overlayRowTexts = (page) =>
  page.evaluate(
    (overlay) => [...document.querySelector(overlay).querySelectorAll("[data-row]")].map((r) => (r.textContent || "").trim()),
    S.OVERLAY,
  )

const overlayGone = (page) => page.evaluate((overlay) => document.querySelector(overlay) === null, S.OVERLAY)

async function scenario(ctx, H) {
  S.removeAfter(ctx, H, UP, DONE)
  // The program waits for GO; a check that fails still lets it end.
  ctx.after(() => H.lib.containerSh(`touch ${GO}; sleep 1; rm -f ${GO}`))
  H.lib.containerSh(`rm -f ${GO}`)

  const phone = await S.phoneOnTerminal(ctx, H)
  await S.runInTerminal(H, phone, PROGRAM, UP)
  await H.sleep(400)

  // The entry turns the mode on, and the notice says output is paused.
  await S.enterSelectMode(H, phone)
  await H.until(async () => (await H.liveToasts(phone.page)).find((t) => NOTICE.test(t)) || null, "the notice that output is paused")
  await H.dismissOwnToasts(phone, "the notice that output is paused")
  const rows = await overlayRowTexts(phone.page)
  H.expect(rows[4] === LINES[0], `the overlay should hold the program's first line on its fifth row; the rows read ${JSON.stringify(rows.slice(3, 8))}`)

  // Output the program prints now does not reach the screen.
  const boxes = await S.readBoxes(phone.page)
  const pitch = await phone.page.evaluate((overlay) => {
    const r = [...document.querySelector(overlay).querySelectorAll("[data-row]")]
    return { cellH: r[1].getBoundingClientRect().top - r[0].getBoundingClientRect().top }
  }, S.OVERLAY)
  const geometry = { left: boxes.left, top: boxes.top, innerWidth: boxes.innerWidth, cellH: pitch.cellH, cellW: await cellWidth(phone.page) }
  H.lib.containerSh(`touch ${GO}`)
  await H.until(() => H.lib.containerSh(`[ -e ${DONE} ] && echo done || true`).trim() || null, "the program to have printed its two more lines")
  await H.sleep(800)
  await H.frames(phone.page)
  const held = await inkByRow(phone.page, geometry, { rows: [4, 5, 6], shot: await S.shot(phone.page) })
  ctx.log(`while the mode is on, ink past the first cells of rows 5 to 7: ${JSON.stringify(held)} pixels`)
  H.expect(held[4] > 0, `the screen should still show the program's first line while the mode is on; row 5 has no ink`)
  H.expect(held[5] === 0 && held[6] === 0, `the program's later lines should not reach the screen while the mode is on; ink on the rows they print on: ${JSON.stringify(held)}`)
  const same = await overlayRowTexts(phone.page)
  H.expect(same[5] === "" && same[6] === "", `the overlay should stay as it was while output is held; rows 6 and 7 read ${JSON.stringify(same.slice(5, 7))}`)

  // Done lets it through, in order.
  await H.press(phone, { name: "^Done selecting text$", selector: "button" })
  await H.waitFor(phone.page, (overlay) => document.querySelector(overlay) === null, "the overlay to go when Done is pressed", { arg: S.OVERLAY })
  await H.sleep(800)
  const after = await inkByRow(phone.page, geometry, { rows: [4, 5, 6], shot: await S.shot(phone.page) })
  ctx.log(`after Done, ink past the first cells of rows 5 to 7: ${JSON.stringify(after)} pixels`)
  H.expect(after[5] > 0 && after[6] > 0, `the held lines should be drawn once Done is pressed; ink on rows 6 and 7: ${JSON.stringify(after)}`)
  await S.enterSelectMode(H, phone)
  const order = await overlayRowTexts(phone.page)
  H.expect(
    JSON.stringify(order.slice(4, 7)) === JSON.stringify(LINES),
    `after Done the screen should hold the three lines in the order they were printed; rows 5 to 7 read ${JSON.stringify(order.slice(4, 7))}`,
  )

  // A press in the message box leaves the mode.
  const box = await phone.page.evaluate(() => {
    const t = [...document.querySelectorAll("textarea")].filter((el) => el.getBoundingClientRect().width > 0).at(-1)
    const r = t.getBoundingClientRect()
    return { x: r.x + r.width / 2, y: r.y + r.height / 2 }
  })
  await phone.page.touchscreen.tap(box.x, box.y)
  await H.until(() => overlayGone(phone.page), "the mode to end on a press in the message box")
  await H.sleep(300)
  const done = await phone.page.evaluate(() => document.querySelector('[data-testid="pane-select-done"]') !== null)
  H.expect(!done, "Copy and Done should leave the pane's cluster once the mode ends")
  ctx.log("a press in the message box left the mode")

  // A press into the message box while the menu that turned the mode on still
  // fades out lands on the menu's backdrop; it leaves the mode all the same and
  // puts the cursor in the message box.
  await H.sleep(600)
  const swallowed = await pressWhileMenuFades(H, phone, box)
  ctx.log(`a press over the message box while the menu faded landed on ${swallowed.target}; the mode ended: ${swallowed.ended}; focus went to ${swallowed.focus}`)
  H.expect(swallowed.target.startsWith("the closing"), `a press over the message box while the menu fades should land on the menu's closing backdrop; it landed on ${swallowed.target}`)
  H.expect(swallowed.ended, "the mode should end on a press over the message box that the fading menu's backdrop took")
  H.expect(swallowed.focus === "the message box", `a press over the message box that the fading menu's backdrop took should put the cursor in the message box; focus is on ${swallowed.focus}`)
  await H.sleep(300)
  const doneAfter = await phone.page.evaluate(() => document.querySelector('[data-testid="pane-select-done"]') !== null)
  H.expect(!doneAfter, "Copy and Done should leave the pane's cluster once a press the fading menu took ends the mode")

  // A computer has no touch: with it driving, the menu opens and has no entry.
  const computer = await H.device(ctx, "computer")
  const { hash } = await require("../terminalRows.js").standaloneRow(H)
  await H.goto(computer, hash, { ready: S.TERMINAL_READY, what: "the terminal to load on the computer" })
  await H.takeOver(computer)
  const touch = await computer.page.evaluate(() => navigator.maxTouchPoints)
  H.expect(touch === 0, `the computer should report no touch points; it reports ${touch}`)
  const onComputer = await computerMenu(H, computer)
  H.expect(onComputer.length > 0 && !onComputer.includes("Select text"), `a computer's pane menu should open without Select text; it offers ${JSON.stringify(onComputer)}`)
  ctx.log(`a computer's pane menu offers ${onComputer.join(", ")}`)

  // The phone now only watches: the take-over card is up, and its menu has no entry.
  await H.until(async () => (await H.paneState(phone.page)).card, "the phone to meet the take-over card once the computer drives")
  const onCard = await S.openPaneMenu(H, phone)
  H.expect(!onCard.includes("Select text"), `the pane menu of a pane the phone only watches should not offer Select text; it offers ${JSON.stringify(onCard)}`)
  ctx.log(`a watching phone's pane menu offers ${onCard.join(", ")}`)
}

// Chooses Select text and presses the message box at `box` while the menu fades
// out. The fade is slowed to a minute and the fading sheet hidden, so the press
// lands on the closing backdrop however long the press takes to arrive; then the
// fade is finished. Says what the press landed on, whether the mode ended and
// where focus is once the menu is gone.
async function pressWhileMenuFades(H, dev, box) {
  await dev.page.evaluate(() => {
    const style = document.createElement("style")
    style.id = "select-check-slow-fade"
    style.textContent =
      '[data-closed] { transition-duration: 60s !important; animation-duration: 60s !important; } [data-slot="dropdown-menu-content"][data-closed] { visibility: hidden !important; }'
    document.head.appendChild(style)
  })
  await S.openPaneMenu(H, dev)
  await H.press(dev, { name: "^Select text$", selector: "[role=menuitem]" })
  await S.waitForOverlay(H, dev)
  await H.waitFor(dev.page, () => document.querySelector('[data-slot$="-backdrop"][data-closed]') !== null, "the menu's backdrop to be fading out")
  await dev.page.evaluate(() => {
    window.__selectPressTarget = null
    // The finger's own press, not one dux hands on to what lies under the backdrop.
    const note = (event) => {
      if (!event.isTrusted) return
      document.removeEventListener("pointerdown", note, { capture: true })
      const t = event.target
      window.__selectPressTarget = t.matches('[data-slot$="-backdrop"][data-closed]')
        ? `the closing ${t.dataset.slot}`
        : `${t.tagName.toLowerCase()} ${t.dataset.slot || t.getAttribute("aria-label") || ""}`.trim()
    }
    document.addEventListener("pointerdown", note, { capture: true })
  })
  await dev.page.touchscreen.tap(box.x, box.y)
  await H.sleep(300)
  const found = await dev.page.evaluate(
    (overlay) => ({ target: window.__selectPressTarget ?? "nothing", ended: document.querySelector(overlay) === null }),
    S.OVERLAY,
  )
  await dev.page.evaluate(() => {
    // Only the closing menu's own; finish() throws on one that never ends.
    for (const closing of document.querySelectorAll("[data-closed]")) {
      for (const animation of closing.getAnimations({ subtree: true })) animation.finish()
    }
    document.getElementById("select-check-slow-fade").remove()
  })
  await H.waitFor(dev.page, () => document.querySelector('[data-slot$="-backdrop"]') === null, "the menu's backdrop to be gone once its fade is finished")
  // The menu hands focus back once it is gone, so focus is read after that.
  await H.sleep(300)
  found.focus = await dev.page.evaluate(() => {
    const focused = document.activeElement
    if (!focused || focused === document.body) return "nothing"
    if (focused.matches('textarea[aria-label="Message"]')) return "the message box"
    return `${focused.tagName.toLowerCase()} ${focused.getAttribute("aria-label") || ""}`.trim()
  })
  return found
}

// The computer's pane menu is the pane header's ⋯; the tab's own ⋯ has the same name.
async function computerMenu(H, dev) {
  await H.press(dev, { name: "^Terminal actions$", selector: "button", within: "header", last: true })
  return H.until(
    () =>
      dev.page.evaluate(() => {
        const items = [...document.querySelectorAll("[role=menuitem]")].filter((e) => e.getBoundingClientRect().width > 0).map((e) => (e.textContent || "").replace(/\s+/g, " ").trim())
        return items.length ? items : null
      }),
    "the computer's pane menu to open",
  )
}

const cellWidth = (page) =>
  page.evaluate((overlay) => {
    const rows = [...document.querySelector(overlay).querySelectorAll("[data-row]")]
    const run = rows.map((r) => r.querySelector("[data-kind=run]")).find(Boolean)
    return run.getBoundingClientRect().width / Number(run.dataset.cells)
  }, S.OVERLAY)

module.exports = {
  protects:
    "On a phone, Select text in the pane's menu turns the select-text mode on with a notice that output is paused, output the program prints meanwhile stays off the screen until Done and then appears in order, a press in the message box leaves the mode, even one the menu that turned the mode on takes while it fades out, which also puts the cursor in the message box, and the entry is absent from the menu of a computer with no touch and of a pane the phone only watches.",
  run: scenario,
}
