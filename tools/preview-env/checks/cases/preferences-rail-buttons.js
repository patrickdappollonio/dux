// In the Preferences dialog's topic list, "Edit agent providers…" and "Open
// config.toml…" are as tall as the topic rows (48px on a phone) and their words
// start as far from the left edge as the rows' words do.

// A box's height and how far its first word starts from its left edge.
const measure = (page, selector, name) =>
  page.evaluate(
    (selector, name) => {
      const dialog = [...document.querySelectorAll('[role="dialog"]')].at(-1)
      const el = [...dialog.querySelectorAll(selector)].find((e) => !name || window.__checkNameOf(e) === name)
      if (!el) return null
      const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT)
      let text = null
      for (let n = walker.nextNode(); n && !text; n = walker.nextNode()) {
        if (n.textContent.trim() && !el.querySelector(".sr-only")?.contains(n)) text = n
      }
      if (!text) return null
      const range = document.createRange()
      range.selectNodeContents(text)
      const box = el.getBoundingClientRect()
      return { height: box.height, wordsAt: range.getBoundingClientRect().left - box.left }
    },
    selector,
    name,
  )

async function oneDevice(H, ctx, kind) {
  const dev = await H.device(ctx, kind)
  await H.goto(dev, "")
  if (dev.phone) {
    await H.press(dev, { name: "^Menu$", selector: "button" })
  } else {
    await H.press(dev, { name: "^Settings$", selector: "button" })
  }
  await H.press(dev, { name: "^Preferences", selector: "[role=menuitem],button" })
  await H.waitForDialog(dev, "^Preferences")
  await H.frames(dev.page)
  const row = await measure(dev.page, "[data-topic]", null)
  H.expect(row, `on a ${kind}, Preferences should list its topics as rows; none was found`)
  for (const name of ["Edit agent providers…", "Open config.toml…"]) {
    const button = await measure(dev.page, "button", name)
    H.expect(button, `on a ${kind}, Preferences should have a "${name}" button beside its topics; none was found`)
    H.expect(
      Math.abs(button.height - row.height) < 0.5,
      `on a ${kind}, "${name}" should be as tall as a topic row (${row.height}px); it is ${button.height}px`,
    )
    H.expect(
      Math.abs(button.wordsAt - row.wordsAt) < 0.5,
      `on a ${kind}, the words of "${name}" should start ${row.wordsAt}px from the left edge as a topic row's do; they start ${button.wordsAt}px from it`,
    )
  }
}

module.exports = {
  protects:
    "In the Preferences dialog's topic list, Edit agent providers… and Open config.toml… are as tall as the topic rows and their words start as far from the left edge as the rows' words do, on a computer and on a phone.",
  async run(ctx, H) {
    await oneDevice(H, ctx, "computer")
    await oneDevice(H, ctx, "phone")
  },
}
