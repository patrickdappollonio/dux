// The New agent picker's footer actions, which leave the list for another
// place, are outlined buttons with an icon (never underlined links or plain
// words), a gap apart, at the height a finger needs on a phone, each wholly
// inside the footer, with the sentence saying what it does on a line under its
// title inside the button, as the launcher's dropdown entries have.
const DOORS = ["Add a new project…", "Add standalone agent…"]

async function doorsOf(page) {
  return page.evaluate((names) => {
    const dialog = [...document.querySelectorAll('[role="dialog"]')].at(-1)
    const footer = dialog && dialog.querySelector('[data-slot="modal-footer"]')
    if (!footer) return null
    const f = footer.getBoundingClientRect()
    return names.map((name) => {
      const el = [...footer.querySelectorAll("button,a")].find((e) => window.__checkNameOf(e) === name)
      if (!el) return { name, found: false }
      const r = el.getBoundingClientRect()
      const style = getComputedStyle(el)
      const byId = (attr) => {
        const id = el.getAttribute(attr)
        return id ? document.getElementById(id) : null
      }
      const line = byId("aria-describedby")
      // The title is the button's own words: the innermost element, other than the line, whose text is the accessible name.
      const title = [...el.querySelectorAll("*")].find((e) => e !== line && !e.children.length && e.textContent.trim() === name)
      const t = title && title.getBoundingClientRect()
      const l = line && line.getBoundingClientRect()
      return {
        name,
        found: true,
        tag: el.tagName.toLowerCase(),
        underlined: /underline/.test(style.textDecorationLine),
        outlined: window.__checkBorderVisible(el),
        icon: Boolean(el.querySelector("svg")),
        height: r.height,
        top: r.top,
        bottom: r.bottom,
        left: r.left,
        right: r.right,
        line: line ? line.textContent.trim() : "",
        lineUnderTitle: Boolean(t && l && l.width > 0 && l.top >= t.bottom - 0.5),
        lineInButton: Boolean(l && l.top >= r.top - 0.5 && l.bottom <= r.bottom + 0.5 && l.left >= r.left - 0.5 && l.right <= r.right + 0.5),
        inside: r.top >= f.top - 0.5 && r.bottom <= f.bottom + 0.5 && r.left >= f.left - 0.5 && r.right <= f.right + 0.5,
      }
    })
  }, DOORS)
}

async function check(H, dev, what, minHeight) {
  await H.goto(dev, "")
  await H.press(dev, { name: "^New agent…$", selector: "button" })
  await H.waitForDialog(dev, "^New agent$")
  const doors = await H.until(async () => {
    const now = await doorsOf(dev.page)
    return now && now.every((d) => d.found) ? now : null
  }, `the picker's footer to show ${DOORS.join(" and ")} on ${what}`)
  for (const d of doors) {
    H.expect(d.tag === "button" && !d.underlined, `on ${what} "${d.name}" should be a button without an underline; it is a ${d.tag}${d.underlined ? ", underlined" : ""}`)
    H.expect(d.outlined, `on ${what} the button "${d.name}" should be outlined like Cancel; its border is not drawn (transparent or none)`)
    H.expect(d.icon, `on ${what} the button "${d.name}" should carry an icon; it has none`)
    H.expect(d.height >= minHeight, `on ${what} the button "${d.name}" should be at least ${minHeight}px tall; it is ${Math.round(d.height)}px`)
    H.expect(d.inside, `on ${what} the button "${d.name}" should lie inside the picker's footer; it sticks out`)
    H.expect(d.line !== "", `on ${what} the button "${d.name}" should say what it does in a line it is described by; it has none`)
    H.expect(d.lineUnderTitle, `on ${what} the line of "${d.name}" should sit under its title; it does not`)
    H.expect(d.lineInButton, `on ${what} the line of "${d.name}" should lie inside the button; it sticks out`)
  }
  const [a, b] = doors
  const gap = Math.max(b.top - a.bottom, b.left - a.right)
  H.expect(gap >= 6, `on ${what} the two doors should be at least 6px apart so a press cannot hit the wrong one; they are ${Math.round(gap)}px apart`)
  await dev.page.keyboard.press("Escape")
  await H.waitForNoDialog(dev, `the picker on Escape on ${what}`)
}

module.exports = {
  protects:
    "The New agent picker's footer actions, Add a new project… and Add standalone agent…, are outlined buttons with an icon, a gap apart, never underlined links or plain words, at least 32px tall on a computer and 40px on a phone, lie inside the footer, and each says what it does on a line under its title inside the button.",
  async run(ctx, H) {
    await check(H, await H.device(ctx, "computer"), "a computer", 32)
    await check(H, await H.device(ctx, "phone"), "a phone", 40)
  },
}
