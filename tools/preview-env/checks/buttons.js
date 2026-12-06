// The devices a button beside another control is measured on, and the
// measuring, shared by the checks that keep the two at one height.

// A computer, a phone, a computer-width window under a finger, and a
// phone-width window with a mouse: the family's touch size is keyed to the
// width and to the pointer, so each of the four can set a different height.
const DEVICES = [
  { what: "a computer", kind: "computer" },
  { what: "a phone", kind: "phone" },
  { what: "a computer-width window under a finger", kind: "phone", width: 1440, height: 900, coarse: true },
  { what: "a phone-width window with a mouse", kind: "computer", width: 390, height: 844, coarse: false },
]

// Opens each device in turn and checks that the window is the one it says.
async function eachDevice(ctx, H, visit) {
  for (const spec of DEVICES) {
    const dev = await H.device(ctx, spec.kind, { width: spec.width, height: spec.height })
    dev.what = spec.what
    await H.goto(dev, "")
    if (spec.coarse !== undefined) {
      const coarse = await dev.page.evaluate(() => matchMedia("(pointer: coarse)").matches)
      H.expect(coarse === spec.coarse, `${spec.what} should have a ${spec.coarse ? "coarse" : "fine"} pointer; it has a ${coarse ? "coarse" : "fine"} one`)
    }
    await visit(dev)
    await dev.page.close()
  }
}

// Whether the page lays itself out as the phone layout.
const phoneLayout = (dev) => dev.page.evaluate(() => document.documentElement.dataset.layout === "phone")

// Opens an entry of the app menu's Configuration submenu, from the place the
// app menu lives in each layout.
async function openConfiguration(H, dev, item) {
  await H.goto(dev, "")
  if (await phoneLayout(dev)) {
    await H.press(dev, { name: "^Menu$", selector: "button" })
    await H.press(dev, { name: "^Configuration$", selector: "button,[role=menuitem]" })
  } else {
    await H.press(dev, { name: "^Settings$", selector: "button" })
    await H.press(dev, { name: "^Configuration$", selector: "[role=menuitem]" })
  }
  await H.press(dev, { name: `^${item}$`, selector: "button,[role=menuitem]" })
}

module.exports = { DEVICES, eachDevice, openConfiguration, phoneLayout }
