// On a phone every Preferences row that holds a value (a field, a choice, the
// favicon swatches) puts its control below its help text, and the help runs the
// whole width of the row; a switch stays beside its label. A value beside its
// help squeezes the help into a narrow column.

// Every setting row on screen, measured: its box, its words' column (label and
// help) and its control.
const rows = (page) =>
  page.evaluate(() => {
    const box = (el) => {
      const r = el.getBoundingClientRect()
      return { left: r.left, right: r.right, top: r.top, bottom: r.bottom, width: r.width }
    }
    return [...document.querySelectorAll("[data-setting-row]")].flatMap((row) => {
      const layout = row.querySelector("[data-form-layout]")
      const help = layout?.querySelector('[id$="help"]')
      const control = layout?.querySelector("[data-form-control]")
      const words = layout?.firstElementChild
      if (!layout || !help || !control || !words) return []
      return [
        {
          key: row.getAttribute("data-setting-row"),
          isSwitch: control.querySelector('[role="switch"]') !== null,
          row: box(row),
          words: box(words),
          help: box(help),
          control: box(control),
        },
      ]
    })
  })

const topicList = (page) =>
  page.evaluate(() => {
    const dialog = [...document.querySelectorAll('[role="dialog"]')].at(-1)
    const topics = dialog ? [...dialog.querySelectorAll("[data-topic]")] : []
    return {
      ids: topics.map((t) => t.getAttribute("data-topic")),
      onList: topics.length > 0 && document.querySelector("[data-setting-row]") === null,
    }
  })

module.exports = {
  protects:
    "On a phone, a Preferences row with a value has its control below its help text and the help text spans the row's width, and a switch stays beside its label.",
  async run(ctx, H) {
    const dev = await H.device(ctx, "phone")
    await H.goto(dev, "")
    await H.press(dev, { name: "^Menu$", selector: "button" })
    await H.press(dev, { name: "^Preferences", selector: "[role=menuitem]" })
    await H.waitForDialog(dev, "^Preferences")
    await H.frames(dev.page)

    const { ids } = await topicList(dev.page)
    H.expect(ids.length > 1, `Preferences should list its topics on a phone; it listed ${ids.length}`)
    let valueRows = 0
    let switchRows = 0
    for (const id of ids) {
      // The list of what differs from the defaults, empty on a fresh stack.
      if (id === "changed") continue
      await H.press(dev, { name: null, selector: `[data-topic="${id}"]`, within: H.DIALOG })
      await H.until(async () => (await rows(dev.page)).length > 0, `the "${id}" topic's rows`, { timeout: 4000 })
      await H.frames(dev.page)
      for (const r of await rows(dev.page)) {
        if (r.isSwitch) {
          switchRows++
          H.expect(
            r.control.left >= r.words.right - 0.5 && r.control.top < r.words.bottom,
            `on a phone, the switch of "${r.key}" should stay beside its label: it starts at x ${r.control.left} and y ${r.control.top}, its words end at x ${r.words.right} and y ${r.words.bottom}`,
          )
        } else {
          valueRows++
          H.expect(
            r.control.top >= r.help.bottom - 0.5,
            `on a phone, the control of "${r.key}" should sit below its help text: it starts at y ${r.control.top}, the help ends at y ${r.help.bottom}`,
          )
          H.expect(
            Math.abs(r.help.width - r.row.width) < 1,
            `on a phone, the help text of "${r.key}" should span its row's width (${r.row.width}px); it is ${r.help.width}px wide`,
          )
        }
      }
      await H.back(dev)
      await H.until(async () => (await topicList(dev.page)).onList, "the topic list after Back", { timeout: 4000 })
    }
    H.expect(valueRows > 0, "Preferences should hold rows with a value on a phone; none was measured")
    H.expect(switchRows > 0, "Preferences should hold switches on a phone; none was measured")
  },
}
