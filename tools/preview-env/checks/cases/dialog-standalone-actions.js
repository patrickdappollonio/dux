// An action that stands alone in a dialog's body, leading on to another step of
// the dialog, is an outlined button with no underline, at the height a finger
// needs on a phone; only a link inside a sentence or one that leaves dux is
// underlined.
const OPENERS = [
  { menu: "^New standalone agent", dialog: "^New standalone agent$", action: "Use an existing folder or project…", icon: true, back: { name: "New standalone agent", dialog: "^Use an existing folder or project$" } },
  { menu: "^New agent from PR", dialog: "^New agent from PR$", action: "or choose an existing project", icon: false },
]

async function actionOf(page, name) {
  return page.evaluate((wanted) => {
    const dialog = [...document.querySelectorAll('[role="dialog"]')].at(-1)
    const el = dialog && [...dialog.querySelectorAll("button,a")].find((e) => window.__checkNameOf(e) === wanted)
    if (!el) return null
    const style = getComputedStyle(el)
    return {
      tag: el.tagName.toLowerCase(),
      underlined: /underline/.test(style.textDecorationLine),
      outlined: window.__checkBorderVisible(el),
      icon: Boolean(el.querySelector("svg")),
      height: el.getBoundingClientRect().height,
    }
  }, name)
}

async function check(H, dev, what, minHeight) {
  for (const o of OPENERS) {
    await H.goto(dev, "")
    await H.press(dev, { name: "^More ways to start$", selector: "button" })
    await H.press(dev, { name: o.menu, selector: "[role=menuitem]" })
    await H.waitForDialog(dev, o.dialog)
    const found = await H.until(() => actionOf(dev.page, o.action), `"${o.action}" to show in its dialog on ${what}`)
    H.expect(
      found.tag === "button" && !found.underlined && found.outlined,
      `on ${what} "${o.action}" should be an outlined button with no underline; it is a ${found.tag}, ${found.underlined ? "underlined" : "not underlined"}, with ${found.outlined ? "a drawn" : "no drawn"} border`,
    )
    H.expect(found.icon === o.icon, `on ${what} "${o.action}" should ${o.icon ? "" : "not "}carry an icon`)
    H.expect(found.height >= minHeight, `on ${what} "${o.action}" should be at least ${minHeight}px tall; it is ${Math.round(found.height)}px`)
    if (o.back && minHeight === 32) {
      // On a computer the picker it leads to has a Back with words, drawn as a button too.
      await H.press(dev, { name: o.action, selector: "button", within: H.DIALOG })
      await H.waitForDialog(dev, o.back.dialog)
      const back = await H.until(() => actionOf(dev.page, o.back.name), `the Back button "${o.back.name}" to show on ${what}`)
      H.expect(
        back.tag === "button" && !back.underlined && back.outlined,
        `on ${what} the Back button "${o.back.name}" should be an outlined button with no underline; it is a ${back.tag}, ${back.underlined ? "underlined" : "not underlined"}, with ${back.outlined ? "a drawn" : "no drawn"} border`,
      )
      await H.press(dev, { name: o.back.name, selector: "button", within: H.DIALOG })
      await H.waitForDialog(dev, o.dialog)
    }
    await dev.page.keyboard.press("Escape")
    await H.waitForNoDialog(dev, `${o.action} dialog on Escape on ${what}`)
  }
}

module.exports = {
  protects:
    "In New standalone agent and New agent from PR, the action that leads on to the existing-project step (Use an existing folder or project…, or choose an existing project) is an outlined button with no underline, at least 32px tall on a computer and 40px on a phone.",
  async run(ctx, H) {
    await check(H, await H.device(ctx, "computer"), "a computer", 32)
    await check(H, await H.device(ctx, "phone"), "a phone", 40)
  },
}
