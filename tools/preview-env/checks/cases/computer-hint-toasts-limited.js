// A toast that only teaches a gesture is asked of dux once per page load and
// shows only while dux says it may: the link hint, raised by clicking a link in
// a terminal whose program uses the mouse, shows once however many clicks a
// page load sees, again after a reload, never after the limit, and again after
// "Show hints again" in Preferences. The terminal, the limit and the counts are
// put back when the check ends.
const { standaloneRow } = require("../terminalRows.js")

const LINK = "https://example.com/dux-hint-check"
const LIMIT = 2
const CLICK_GAP_MS = 700
const SETTLE_MS = 1200
const READY_FILE = "/tmp/hint-check-ready"

// The program: switch the mouse on, then print a link in the screen's top left
// corner, where the cells are found without reading the terminal.
const PROGRAM = String.raw`printf '\033[H\033[?1000h\033[?1006h\033]8;;${LINK}\033\\hintlink\033]8;;\033\\\n'; touch ${READY_FILE}`

// Installed into every page before the app runs: counts the hint toasts the page
// draws (each toast once, however long it stays) and records the links the page
// opens, which a real browser would turn into tabs.
function installHintWatch() {
  window.__hintToasts = 0
  window.__opened = []
  window.open = (...args) => {
    window.__opened.push(String(args[0]))
    return null
  }
  const seen = new WeakSet()
  const scan = () => {
    for (const toast of document.querySelectorAll("[data-sonner-toast]")) {
      if (!seen.has(toast) && /dux opened that link in your browser/.test(toast.textContent || "")) {
        seen.add(toast)
        window.__hintToasts++
      }
    }
  }
  new MutationObserver(scan).observe(document, { childList: true, subtree: true, characterData: true })
}

const counts = (page) => page.evaluate(() => ({ toasts: window.__hintToasts, opened: window.__opened.length }))

// The centre of the terminal's first cell, on the pane on screen.
const firstCell = (page) =>
  page.evaluate(() => {
    const screens = [...document.querySelectorAll('[data-testid="terminal-pane"] .xterm-screen')]
    const screen = screens.find((s) => s.getBoundingClientRect().width > 0)
    if (!screen) return null
    const r = screen.getBoundingClientRect()
    return { x: r.left + 12, y: r.top + 6 }
  })

// Focuses the terminal without a click, which would be reported to a program
// that has the mouse on, and the shell would take the report for typing.
const focusTerminal = (dev) =>
  dev.page.evaluate(() => {
    const keys = [...document.querySelectorAll('[data-testid="terminal-container"] textarea')]
    keys.at(-1)?.focus()
  })

// Puts the program in the terminal and waits until it has printed the link, which
// a file it leaves behind says.
async function startProgram(H, dev) {
  H.lib.containerSh(`rm -f ${READY_FILE}`)
  await focusTerminal(dev)
  await dev.page.keyboard.type(PROGRAM)
  await dev.page.keyboard.press("Enter")
  await H.until(
    () => H.lib.containerSh(`[ -e ${READY_FILE} ] && echo ready || true`).trim() || null,
    `the program to have printed the link "hintlink" in the terminal's top left corner`,
  )
  return H.until(() => firstCell(dev.page), "the terminal's screen to be on screen")
}

async function clickLink(dev, cell, times) {
  for (let i = 0; i < times; i++) {
    await dev.page.mouse.click(cell.x, cell.y)
    await new Promise((resolve) => setTimeout(resolve, CLICK_GAP_MS))
  }
}

// The program leaves the mouse switched on in the shell, so the shell is told it is not.
async function switchMouseOff(dev) {
  await focusTerminal(dev)
  await dev.page.keyboard.type(String.raw`printf '\033[?1000l\033[?1006l'`)
  await dev.page.keyboard.press("Enter")
}

module.exports = {
  protects:
    "In a terminal whose program uses the mouse, clicking a link several times in one page load shows the link hint toast once and asks dux once; after a reload it shows again, once the limit is spent it never does, and Show hints again in Preferences brings it back.",
  async run(ctx, H) {
    const holder = {}
    try {
      await scenario(ctx, H, holder)
    } finally {
      if (holder.dev) await switchMouseOff(holder.dev).catch(() => {})
    }
  },
}

async function scenario(ctx, H, holder) {
  const { hash } = await standaloneRow(H)
  const before = await H.lib.get("/api/v1/bootstrap")
  // Registered before the first change, so an interrupt in between still runs it.
  ctx.after(async () => {
    await H.lib.api("PATCH", "/api/v1/config/settings", { ui: { hint_toast_limit: before.hint_toast_limit } })
    await H.lib.api("POST", "/api/v1/hints/reset")
    H.lib.containerSh(`rm -f ${READY_FILE}`)
  })
  await H.lib.api("POST", "/api/v1/hints/reset")
  await H.lib.api("PATCH", "/api/v1/config/settings", { ui: { hint_toast_limit: LIMIT } })

  const dev = await H.device(ctx, "computer")
  holder.dev = dev
  await dev.page.evaluateOnNewDocument(installHintWatch)
  let claims = []
  dev.page.on("request", (request) => {
    if (request.method() === "POST" && new URL(request.url()).pathname === "/api/v1/hints/claim") {
      claims.push(request.postData() || "")
    }
  })
  const load = async () => {
    claims = []
    await H.goto(dev, hash)
    await H.drive(dev)
    return startProgram(H, dev)
  }
  // A fixed wait, because the time is the behaviour: a second toast or a second
  // request would come within it.
  const settle = () => new Promise((resolve) => setTimeout(resolve, SETTLE_MS))

  // First load: three clicks, one toast, one question to dux.
  let cell = await load()
  await clickLink(dev, cell, 3)
  await settle()
  let now = await counts(dev.page)
  H.expect(now.opened === 3, `three clicks on the link should open it three times; it was opened ${now.opened} times`)
  H.expect(now.toasts === 1, `three clicks in one page load should show the link hint once; it showed ${now.toasts} times`)
  H.expect(
    claims.length === 1 && /link_forward/.test(claims[0]),
    `three clicks in one page load should ask dux once about link_forward; it was asked ${claims.length} times: ${JSON.stringify(claims)}`,
  )

  // Second load: the hint shows again, the limit not being spent yet.
  cell = await load()
  await clickLink(dev, cell, 2)
  await settle()
  now = await counts(dev.page)
  H.expect(now.toasts === 1, `after a reload the link hint should show once more; it showed ${now.toasts} times`)
  H.expect(claims.length === 1, `after a reload dux should be asked once; it was asked ${claims.length} times`)

  // Third load: ${LIMIT} showings are spent, so dux says no and nothing shows.
  cell = await load()
  await clickLink(dev, cell, 2)
  await settle()
  now = await counts(dev.page)
  H.expect(now.opened === 2, `the link should still open once the hint is spent; it was opened ${now.opened} times`)
  H.expect(now.toasts === 0, `once the link hint has shown ${LIMIT} times it should never show; it showed ${now.toasts} times`)
  H.expect(claims.length === 1, `dux should still be asked once per page load; it was asked ${claims.length} times`)

  // Preferences brings it back, on this very page.
  await H.press(dev, { name: "^Settings$", selector: "button" })
  await H.press(dev, { name: "^Preferences", selector: "[role=menuitem],button" })
  await H.waitForDialog(dev, "^Preferences")
  await H.press(dev, { name: "^Attention and messages", selector: "[data-topic]" })
  await H.press(dev, { name: "^Show hints again$", selector: "button" })
  await H.until(
    async () => (await H.liveToasts(dev.page)).find((t) => /Every hint toast will show again, up to 2 times each/.test(t)),
    "the confirmation that every hint will show again",
  )
  await dev.page.keyboard.press("Escape")
  await H.waitForNoDialog(dev, "Preferences to close")
  await H.dismissOwnToasts(dev, "the confirmation of Show hints again")
  claims = []
  await clickLink(dev, cell, 2)
  await settle()
  now = await counts(dev.page)
  H.expect(now.toasts === 1, `after Show hints again the link hint should show once more on the same page; it showed ${now.toasts} times`)
  H.expect(claims.length === 1, `after Show hints again dux should be asked once; it was asked ${claims.length} times`)
}
