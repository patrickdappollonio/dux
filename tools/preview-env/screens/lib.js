// Shared plumbing for the committed screenshot scenes: one browser contract and
// one REST client, so a scene file holds only what makes its own picture.
//
// The launch contract is shot.js's: the scale is a browser flag, the CDP metrics
// override is sent with deviceScaleFactor 0, and SwiftShader is asked for by
// name so the terminal's webgl canvas is not captured black.
const { spawnSync } = require("child_process")
const path = require("path")
const { captureProblem, decodePng, inkRatio, measureInk } = require("./ink.js")

// Required inside `open` rather than here: loading a scene must cost nothing but
// node, so the website suite's loop test reads every scene without this
// directory's dependencies installed.
const puppeteer = () => require("puppeteer-core")

const PORT = process.env.DUX_PORT || "8790"
const BASE = `http://127.0.0.1:${PORT}`

const DESKTOP = { width: 1440, height: 900 }
const PHONE = { width: 390, height: 844 }

const sleep = (ms) => new Promise((r) => setTimeout(r, ms))

// --- REST ------------------------------------------------------------------

// dux refuses a change with "in-the-way" while another agent start is running, which a staging that
// restarts several agents meets between steps; the refusal is retried for a minute, then thrown.
const IN_THE_WAY_RETRY_MS = 60000

async function api(method, path, body) {
  const giveUpAt = Date.now() + IN_THE_WAY_RETRY_MS
  let res
  let text
  for (;;) {
    res = await fetch(BASE + path, {
      method,
      headers: body ? { "content-type": "application/json" } : {},
      body: body ? JSON.stringify(body) : undefined,
    })
    text = await res.text()
    if (res.status !== 409 || !text.includes('"in-the-way"') || Date.now() >= giveUpAt) break
    await sleep(1000)
  }
  if (!res.ok) throw new Error(`${method} ${path} -> ${res.status} ${text.slice(0, 400)}`)
  try {
    return JSON.parse(text)
  } catch {
    return null
  }
}

const get = (path) => api("GET", path)

// dux makes one agent at a time and answers a create with a record to follow, so a
// create is not over when its POST returns. This waits for the record to end and
// answers it; one that ends failed or partial throws with the record's own words.
// Every script that creates an agent goes through here, which is also what keeps
// the next create from meeting the 409 of one still running.
async function createAgent(body, timeoutMs = 90000) {
  let record = await api("POST", "/api/v1/sessions", body)
  const name = body.name || body.kind
  const deadline = Date.now() + timeoutMs
  while (record && ["running", "unknown"].includes(record.state)) {
    if (Date.now() >= deadline) {
      throw new Error(`creating the agent ${name} was still ${record.state} after ${timeoutMs / 1000} seconds`)
    }
    record = await get(`/api/v1/operations/${record.id}?wait_seconds=20`)
  }
  if (!record || record.state !== "succeeded") {
    const state = record ? record.state : "answered no record"
    throw new Error(`creating the agent ${name} ${state}: ${(record && record.message) || "dux gave no reason"}`)
  }
  return record
}

// The fake provider reads its fixture out of the global environment, so the
// scene picked for an agent is whatever was set when its process was spawned.
const setFixture = (name) => api("PUT", "/api/v1/global-env", { env: { DUX_FAKE_FIXTURE: name } })

// The preview volume keeps the config it was first seeded with, which may still
// say the old side; a fresh install has the banner on top.
const pinBannerTop = () =>
  api("PATCH", "/api/v1/config/settings", { ui: { pr_banner_position: "top" } })

// Every agent by its display title, which is the name the seed gave it.
async function agents() {
  const list = await get("/api/v1/sessions")
  return Object.fromEntries(list.map((s) => [s.title, s]))
}

async function project(path) {
  const list = await get("/api/v1/projects")
  const found = list.find((p) => p.path === path)
  if (!found) throw new Error(`no project seeded at ${path}`)
  return found
}

// Restart one agent on a chosen fixture and let it stream for `seconds`: a pane
// streaming for minutes is a wall of test-batch lines, and the committed shots
// show a session that just came up.
async function freshen(id, seconds, fixture = "working") {
  await setFixture(fixture)
  await api("POST", `/api/v1/sessions/${id}/kill`)
  await sleep(1500)
  await api("POST", `/api/v1/sessions/${id}/reconnect`)
  await sleep(seconds * 1000)
}

// --- Inside the container ---------------------------------------------------

// Git remotes and worktree files have no REST route, so filesystem facts are
// seeded through the container's own shell. Docker access is resolved as up.sh
// resolves it: directly when this shell has it, through `sg docker` when the
// group was added without a re-login.
const composeDir = path.resolve(__dirname, "..")
let directDocker = null

// The compose project tells this stack's container from another one's, so the
// `sg` path carries it into its sub-shell explicitly and only when set, leaving
// an unset project on compose's own default rather than an empty string.
function projectExport() {
  const project = process.env.COMPOSE_PROJECT_NAME
  return project ? `export COMPOSE_PROJECT_NAME=${JSON.stringify(project)} && ` : ""
}

// One argument for `sg -c`'s shell, byte for byte. Single quotes keep a
// here-document's newlines, which a double-quoted JSON string turns into `\n`.
function shellQuote(text) {
  return `'${text.replace(/'/g, `'\\''`)}'`
}

function containerSh(script) {
  if (directDocker === null) {
    directDocker = spawnSync("docker", ["info"], { stdio: "ignore" }).status === 0
  }
  const args = ["compose", "exec", "-T", "dux", "sh", "-euc", script]
  const result = directDocker
    ? spawnSync("docker", args, { cwd: composeDir, encoding: "utf8" })
    : spawnSync(
        "sg",
        [
          "docker",
          "-c",
          `cd ${JSON.stringify(composeDir)} && ${projectExport()}docker compose exec -T dux sh -euc ${shellQuote(script)}`,
        ],
        { encoding: "utf8" },
      )
  if (result.status !== 0) {
    const detail = (result.stderr || result.stdout || "").trim()
    throw new Error(`container command failed: ${detail || result.status}`)
  }
  return result.stdout
}

// --- Browser ---------------------------------------------------------------

// Headless Chromium does not reliably report a fine pointer with hover, and the
// app picks the typing surface and a dialog's focus on open by the pointer, so a
// check standing in for a computer says "mouse" outright.
// The scenes leave it off: their pictures were taken without it.
const FINE_POINTER =
  "--blink-settings=primaryHoverType=2,availableHoverTypes=2,primaryPointerType=4,availablePointerTypes=4"

function launchArgs(width, height, { scale = 2, finePointer = false } = {}) {
  return [
    "--no-sandbox",
    "--disable-dev-shm-usage",
    "--force-color-profile=srgb",
    "--hide-scrollbars",
    `--force-device-scale-factor=${scale}`,
    `--window-size=${width},${height}`,
    "--use-gl=angle",
    "--use-angle=swiftshader",
    "--enable-unsafe-swiftshader",
    ...(finePointer ? [FINE_POINTER] : []),
  ]
}

// One browser, with no page of its own. `scale` and `finePointer` suit the check
// suite's cheaper 1x render and mouse. `ownSignals` is for a caller that handles
// Ctrl-C itself: otherwise puppeteer kills the browser and ends the process on
// the signal, before the caller's clean-up.
async function launch({ mobile = false, width, height, scale = 2, finePointer = false, ownSignals = false } = {}) {
  const preset = mobile ? PHONE : DESKTOP
  return puppeteer().launch({
    executablePath: process.env.CHROME,
    headless: "new",
    defaultViewport: null,
    args: launchArgs(width || preset.width, height || preset.height, { scale, finePointer }),
    ...(ownSignals ? { handleSIGINT: false, handleSIGTERM: false, handleSIGHUP: false } : {}),
  })
}

// A page standing in for one device, in a browser or in one of its contexts (a
// second context is a second device: its own storage, so its own browser id).
// `screen` overrides what the page reads as the device's screen as well as its
// viewport: the app decides "phone" by the screen's short side on a touch
// device, so a phone check sets it and the scenes leave it off. `userAgent`
// names the device the server will say is driving.
async function devicePage(
  target,
  { mobile = false, width, height, screen = false, userAgent = null } = {},
) {
  const preset = mobile ? PHONE : DESKTOP
  const w = width || preset.width
  const h = height || preset.height
  const page = await target.newPage()
  if (userAgent) await page.setUserAgent(userAgent)
  const cdp = await page.createCDPSession()
  const metrics = { width: w, height: h, deviceScaleFactor: 0, mobile }
  await cdp.send("Emulation.setDeviceMetricsOverride", metrics)
  // Defined on the page rather than through the metrics override: headless
  // Chromium left the page's screen unchanged when the override named one.
  if (screen) {
    await page.evaluateOnNewDocument(
      (sw, sh) => {
        for (const [key, value] of Object.entries({ width: sw, height: sh, availWidth: sw, availHeight: sh })) {
          Object.defineProperty(window.screen, key, { configurable: true, get: () => value })
        }
      },
      w,
      h,
    )
  }
  if (mobile) {
    await cdp.send("Emulation.setTouchEmulationEnabled", { enabled: true, maxTouchPoints: 5 })
    await cdp.send("Emulation.setEmitTouchEventsForMouse", {
      enabled: true,
      configuration: "mobile",
    })
  }
  // A window opened at a size the platform will not give can write the window's
  // pixels rather than the emulated viewport's, so the viewport is checked before
  // every capture and the override re-sent only when it has drifted: re-sending
  // is a viewport change, and a base-ui menu closes on one, which turns a picture
  // of an open menu into a picture of the strip it hangs off.
  const reassert = async () => {
    const now = await page.evaluate(() => ({
      width: window.innerWidth,
      height: window.innerHeight,
    }))
    if (now.width === w && now.height === h) return
    await cdp.send("Emulation.setDeviceMetricsOverride", metrics)
  }
  return { page, cdp, reassert, metrics, width: w, height: h }
}

async function open({ mobile = false, width, height } = {}) {
  const browser = await launch({ mobile, width, height })
  return { browser, ...(await devicePage(browser, { mobile, width, height })) }
}

// The preview serves with no password, so every page load opens under the red
// no-password banner. A picture of anything else must not carry it, and the
// banner's own Dismiss removes it for this page load, so that is what every load
// does. The one scene that is a picture of the banner asks to keep it.
async function goto(page, hash, { keepNoPasswordBanner = false } = {}) {
  await page.goto(BASE + "/" + (hash || ""), { waitUntil: "networkidle0", timeout: 45000 })
  await sleep(1500)
  if (keepNoPasswordBanner) return
  await dismissNoPasswordBanner(page)
}

// The banner's own Dismiss, for this page load only. True when there was one.
async function dismissNoPasswordBanner(page) {
  const dismissed = await page.evaluate(() => {
    const banner = document.querySelector('[data-testid="no-auth-banner"]')
    const button =
      banner &&
      [...banner.querySelectorAll("button")].find((b) => /^dismiss$/i.test((b.textContent || "").trim()))
    if (!button) return false
    button.click()
    return true
  })
  if (dismissed) await sleep(500)
  return dismissed
}

// Give an agent exactly `count` terminals of its own, docked under it, and hand
// back a hook closing the ones this added: a scene that docks terminals must put
// the agent back, or every later shot of it grows a dock.
async function dockTerminals(sessionId, count) {
  const own = async () =>
    ((await get("/api/v1/workspace")).terminals || []).filter(
      (t) => t.owner.kind === "session" && t.owner.session_id === sessionId,
    )
  const before = (await own()).map((t) => t.id)
  for (let i = before.length; i < count; i++) {
    await api("POST", `/api/v1/sessions/${sessionId}/terminals`)
    await sleep(800)
  }
  const added = (await own()).map((t) => t.id).filter((id) => !before.includes(id))
  return async () => {
    for (const id of added) {
      await api("DELETE", `/api/v1/sessions/${sessionId}/terminals/${id}?force_connected=true`).catch(
        () => {},
      )
    }
  }
}

// Give the seeded project or standalone terminal row exactly `count` tabs, and
// hand back the row's first tab's address and a hook closing the tabs this added,
// or every later shot of the list shows its grown tab count.
async function growTerminalRow(kind, count) {
  const tabs = async (rowId) =>
    ((await get("/api/v1/workspace")).terminals || []).filter((t) => t.row && t.row.id === rowId)
  const first = ((await get("/api/v1/workspace")).terminals || []).find(
    (t) => t.owner.kind === kind && t.row && t.row.tab_index === 0,
  )
  if (!first) throw new Error(`the seed has no ${kind} terminal row to grow`)
  const rowId = first.row.id
  const before = (await tabs(rowId)).map((t) => t.id)
  for (let i = before.length; i < count; i++) {
    await api("POST", `/api/v1/terminal-rows/${rowId}/terminals`)
    await sleep(800)
  }
  const added = (await tabs(rowId)).map((t) => t.id).filter((id) => !before.includes(id))
  const path = (id) =>
    kind === "project" ? `/api/v1/projects/${first.owner.project_id}/terminals/${id}` : `/api/v1/terminals/${id}`
  return {
    id: first.id,
    rowId,
    hash: kind === "project" ? `#/project/${first.owner.project_id}/terminal/${first.id}` : `#/terminal/${first.id}`,
    undo: async () => {
      for (const id of added) await api("DELETE", `${path(id)}?force_connected=true`).catch(() => {})
    },
  }
}

// The seeded standalone terminal row grown to two tabs, its second tab's shell
// told to ignore the signals a close sends, and that tab closed from the API:
// it stays in the row's strip as Closing, and the page is left on the row's
// first tab. `after` gets the force-stop and the row's undo before anything
// changes, so a scene that fails half way leaves no closing shell behind.
async function closingRowTab(page, after) {
  const row = await growTerminalRow("standalone", 2)
  const second = ((await get("/api/v1/workspace")).terminals || []).find(
    (t) => t.row && t.row.id === row.rowId && t.id !== row.id,
  )
  // The shell leaves this file once it ignores the signals, so the close waits
  // for the shell itself and not for a pause.
  const trapped = "/tmp/closing-row-tab-trapped"
  containerSh(`rm -f ${trapped}`)
  after(async () => {
    if (second) {
      await api("DELETE", `/api/v1/terminals/${second.id}?force_stop=true&force_connected=true`).catch(() => {})
      await sleep(1000)
    }
    await row.undo()
    containerSh(`rm -f ${trapped}`)
  })
  if (!second) throw new Error("the standalone row has no second tab to close")
  await goto(page, `#/terminal/${second.id}`)
  await takeOver(page)
  await page.mouse.click(900, 500)
  await page.keyboard.type(`trap '' HUP TERM INT; touch ${trapped}`, { delay: 20 })
  await page.keyboard.press("Enter")
  const deadline = Date.now() + 15000
  while (containerSh(`test -f ${trapped} && echo trapped || true`).trim() !== "trapped") {
    if (Date.now() > deadline) {
      throw new Error("the second tab's shell did not say it ignores the signals a close sends within 15 seconds")
    }
    await sleep(100)
  }
  await goto(page, row.hash)
  await takeOver(page)
  await api("DELETE", `/api/v1/terminals/${second.id}?force_connected=true`)
  await sleep(1500)
  return { row, closing: second }
}

// A phone reopens an agent on the part this browser last left it on, so a scene
// that showed a terminal earlier leaves the next one there. This puts the screen
// back on the agent through its own switch.
async function showAgent(page) {
  await page.evaluate(() => {
    const toggle = document.querySelector('[data-testid="pane-part-switch"]')
    if (toggle && /^Show the agent/.test(toggle.getAttribute("aria-label") || "")) toggle.click()
  })
}

// A capture opens a real connection to the PTY, so it arrives as a watcher and
// the full-pane card covers the terminal until this presses its button.
async function takeOver(page) {
  for (let i = 0; i < 20; i++) {
    const pressed = await page.evaluate(() => {
      const btn = [...document.querySelectorAll("button")].find((b) =>
        /take over/i.test(b.textContent || ""),
      )
      if (!btn) return false
      btn.click()
      return true
    })
    if (pressed) {
      await sleep(3000)
      return true
    }
    await sleep(500)
  }
  return false
}

// Toasts stack over the bottom of the page and are never part of a scene.
// Hidden with a stylesheet rather than removed: the toaster's list is a node
// React owns, and React throws a removeChild error and takes the app down when
// its next attempt to drop the list finds it gone. A rule also covers a toast
// raised after this call, and lasts until the page navigates.
async function clearToasts(page) {
  await page.evaluate(() => {
    if (document.getElementById("screens-hide-toasts")) return
    const style = document.createElement("style")
    style.id = "screens-hide-toasts"
    style.textContent = "[data-sonner-toaster] { display: none !important; }"
    document.head.appendChild(style)
  })
  await sleep(200)
}

async function openPhoneAgent(page, after) {
  const by = await agents()
  const id = by["fix-login-redirect"].id
  after(await dockTerminals(id, 1))
  await goto(page, `#/agent/${id}`)
  await takeOver(page)
  await sleep(1000)
  await showAgent(page)
  await sleep(1500)
}

// --- Geometry --------------------------------------------------------------

// A crop rect read while its element is still moving frames the wrong thing,
// and the picture that comes out looks perfectly valid. A sidebar row's actions
// menu re-positions itself about a second after it opens, so a scene asks for its
// box only once the box has held still.
//
// `read` returns the box, or null while there is nothing to measure yet.
async function steadyBox(read, { what = "the element", still = 600, gap = 150, timeout = 8000 } = {}) {
  const same = (a, b) =>
    a && b && ["x", "y", "width", "height"].every((k) => Math.abs(a[k] - b[k]) < 0.5)
  const deadline = Date.now() + timeout
  let last = null
  let since = 0
  while (Date.now() < deadline) {
    const now = await read()
    if (same(now, last)) {
      since += gap
      if (since >= still) return now
    } else {
      since = 0
    }
    last = now
    await sleep(gap)
  }
  if (!last) throw new Error(`nothing to frame: ${what} never measured`)
  // Deliberately not a throw: a box still moving after eight seconds is longer
  // than any animation this app runs, and the picture plus a word on stderr is
  // worth more than a refused scene with nothing to look at.
  console.error(`  ${what} never settled; framing the last box it reported`)
  return last
}

// Bounding box of every element matching any selector, unioned, in CSS pixels
// and clamped to the viewport.
async function boxOf(page, selectors, pad = 0, bounds = DESKTOP) {
  const r = await page.evaluate((sels) => {
    let x0 = Infinity
    let y0 = Infinity
    let x1 = -Infinity
    let y1 = -Infinity
    for (const s of sels) {
      for (const el of document.querySelectorAll(s)) {
        const b = el.getBoundingClientRect()
        if (b.width === 0 && b.height === 0) continue
        x0 = Math.min(x0, b.x)
        y0 = Math.min(y0, b.y)
        x1 = Math.max(x1, b.right)
        y1 = Math.max(y1, b.bottom)
      }
    }
    return Number.isFinite(x0) ? { x0, y0, x1, y1 } : null
  }, selectors)
  if (!r) throw new Error(`no elements for ${selectors.join(", ")}`)
  const x = Math.max(0, Math.round(r.x0 - pad))
  const y = Math.max(0, Math.round(r.y0 - pad))
  return {
    x,
    y,
    width: Math.min(bounds.width - x, Math.round(r.x1 + pad) - x),
    height: Math.min(bounds.height - y, Math.round(r.y1 + pad) - y),
  }
}

// --- Pointer helpers -------------------------------------------------------

// Click by aria-label; nth picks among equal labels.
async function clickLabel(page, label, nth = 0) {
  const ok = await page.evaluate(
    (l, n) => {
      const els = [...document.querySelectorAll(`[aria-label="${l}"]`)]
      if (!els[n]) return false
      els[n].click()
      return true
    },
    label,
    nth,
  )
  if (!ok) throw new Error(`no element with aria-label ${label} #${nth}`)
  await sleep(700)
}

// A real pointer click: base-ui menu items act on pointer events, not on the
// synthetic click an element.click() dispatches.
async function clickText(page, source, sel = "button,[role=menuitem]") {
  const box = await page.evaluate(
    (s, r) => {
      const rx = new RegExp(r, "i")
      const el = [...document.querySelectorAll(s)].find((b) => rx.test(b.textContent || ""))
      if (!el) return null
      const b = el.getBoundingClientRect()
      return { x: b.x + b.width / 2, y: b.y + b.height / 2 }
    },
    sel,
    source,
  )
  if (!box) throw new Error(`no ${sel} matching ${source}`)
  await page.mouse.click(box.x, box.y)
  await sleep(900)
}

// --- Staging ---------------------------------------------------------------

// The sidebar order every scene is shot against: the manual order, which is the
// order on screen only while every agent is busy. The default sort is "active
// first", so ask `displayOrder` for the rows a staging actually puts on screen.
const SIDEBAR_ORDER = [
  "design-notes",
  "review-billing",
  "polish-onboarding",
  "refactor-cache",
  "add-rate-limits",
  "fix-login-redirect",
]

// The staging a scene gets when it names none.
const DEFAULT_STAGING = "all-working"

// A staging per group of screenshots, because each group is about different
// things: "all-working" is the busy workspace, one agent needing you; "twin" is
// both front ends side by side, half the agents idle; "standalone" runs the
// folder agent on the transcript provider for its one scripted session.
//
// A staging names a fixture per agent, and optionally the provider its first tab
// runs; the provider defaults to `fake`.
const BUSY = {
  // The folder agent runs the transcript provider for its own screenshot, where a
  // ticking counter always reads Working. Staged among the others it runs the fake
  // provider, so its state follows the fixture like every other agent's.
  "design-notes": { fixture: "working", provider: "fake" },
  "review-billing": { fixture: "attention" },
  "polish-onboarding": { fixture: "working" },
  "refactor-cache": { fixture: "working" },
  "add-rate-limits": { fixture: "working" },
  "fix-login-redirect": { fixture: "working" },
}

const STAGINGS = {
  "all-working": BUSY,
  twin: {
    ...BUSY,
    "design-notes": { fixture: "steady", provider: "fake" },
    "review-billing": { fixture: "steady" },
    "polish-onboarding": { fixture: "steady" },
  },
  standalone: { ...BUSY, "design-notes": { fixture: "working", provider: "claude" } },
  // One agent waiting on you, one whose last turn failed, two working and two
  // idle: the attention page's picture of every state the sidebar words.
  failed: {
    ...BUSY,
    "design-notes": { fixture: "steady", provider: "fake" },
    "polish-onboarding": { fixture: "failed" },
    "fix-login-redirect": { fixture: "steady" },
  },
}

// The fixtures that leave an agent busy. "steady" is the quiet one; the rest
// stream or ring, and the sidebar's active-first sort floats them.
const BUSY_FIXTURES = new Set(["working", "attention", "attention-delayed"])

// The rows a staging actually puts on screen, top to bottom: the pinned order
// partitioned the way the default sort partitions it. Under "all-working" every
// agent is busy and this is SIDEBAR_ORDER itself; under "twin" the idle agents
// follow the busy ones.
function displayOrder(name) {
  const want = STAGINGS[name]
  if (!want) throw new Error(`unknown staging ${name}; have ${Object.keys(STAGINGS).join(", ")}`)
  const busy = (title) => BUSY_FIXTURES.has(want[title].fixture)
  return [...SIDEBAR_ORDER.filter(busy), ...SIDEBAR_ORDER.filter((title) => !busy(title))]
}

// The agent the busy stagings leave waiting on you, and the fixture that rings
// the bell it waits with.
const ATTENTION_AGENT = "review-billing"

// Re-arm that agent's needs-you flag, on the same path `stage` relights an agent
// on: the flag clears the moment someone looks at the pane, so any scene that
// opens this agent leaves without one. A scene about the flag calls this before
// it shoots, and a scene that clears it puts it back afterwards.
async function armAttention(title = ATTENTION_AGENT, timeoutMs = 40000) {
  const by = await agents()
  const session = by[title]
  if (!session) throw new Error(`the seed has not created ${title}`)
  await setFixture("attention")
  await api("POST", `/api/v1/sessions/${session.id}/kill`)
  await sleep(1200)
  await api("POST", `/api/v1/sessions/${session.id}/reconnect`)

  // Wait for the flag itself, not for the restart: the fixture rings the bell
  // once, shortly after it comes up, and resetting the global environment
  // before the provider spawns would hand the next spawn the wrong fixture.
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    const now = (await get("/api/v1/sessions")).find((s) => s.id === session.id)
    if (now && now.needs_attention) {
      await setFixture("working")
      return
    }
    await sleep(500)
  }
  await setFixture("working")
  throw new Error(`${title} never raised its needs-you flag`)
}

// The word that agent's row wears once the flag is up. A scene about the flag
// asks for it through `expectStateWord`.
const ATTENTION_WORD = "Needs you"

// The sidebar order is posted whole, and the server refuses it while the
// workspace holds an agent the seed did not make.
async function refuseForeignAgents() {
  const titles = (await get("/api/v1/sessions")).map((s) => s.title)
  const foreign = titles.filter((title) => !SIDEBAR_ORDER.includes(title))
  if (foreign.length === 0 && titles.length === SIDEBAR_ORDER.length) return
  const named = foreign.length > 0 ? ` (${foreign.join(", ")})` : ""
  throw new Error(
    `the preview workspace holds ${titles.length} agents and the screenshot seed makes ${SIDEBAR_ORDER.length}${named}. ` +
      "The journeys need a fresh preview workspace: wipe it with `docker compose down -v` in tools/preview-env, bring the preview up again, and rerun.",
  )
}

// A folder agent's folder is re-made by the seed, and dux learns it is back from
// a look of its own a moment later; until then a reconnect is refused with the
// folder gone. Retried for that moment only: any other refusal is thrown at once.
const FOLDER_SEEN_MS = 15000
async function reconnectOnceFolderSeen(id) {
  const giveUpAt = Date.now() + FOLDER_SEEN_MS
  for (;;) {
    try {
      return await api("POST", `/api/v1/sessions/${id}/reconnect`)
    } catch (error) {
      if (!/no longer exists/.test(error.message) || Date.now() >= giveUpAt) throw error
      await sleep(500)
    }
  }
}

// Relight every agent on the fixture its staging asks for. The fixture is read
// at spawn, so each agent is stopped and started with the global environment
// holding the value meant for it.
async function stage(name) {
  const want = STAGINGS[name]
  if (!want) throw new Error(`unknown staging ${name}; have ${Object.keys(STAGINGS).join(", ")}`)
  await refuseForeignAgents()
  const by = await agents()

  for (const title of SIDEBAR_ORDER) {
    const session = by[title]
    if (!session) throw new Error(`the seed has not created ${title}`)
    // Only an agent whose staging names a provider has its first tab retargeted.
    // Everything else keeps the providers the seed gave it, which leaves
    // refactor-cache with one tab per provider for the tab-strip shots.
    const provider = want[title].provider
    if (provider && session.tabs[0].provider !== provider) {
      await api("PATCH", `/api/v1/sessions/${session.id}/tabs/${session.tabs[0].id}`, { provider })
    }
    await setFixture(want[title].fixture)
    await api("POST", `/api/v1/sessions/${session.id}/kill`)
    await sleep(1200)
    await reconnectOnceFolderSeen(session.id)
    await sleep(2500)
    const now = (await get("/api/v1/sessions")).find((s) => s.id === session.id)
    for (const tab of now.tabs) {
      if (!tab.has_live_process) {
        await api("POST", `/api/v1/sessions/${session.id}/tabs/${tab.id}/start`)
        await sleep(1200)
      }
    }
    console.log(`  ${title.padEnd(20)} -> ${want[title].fixture}`)
  }
  await setFixture("working")

  await api("POST", "/api/v1/sessions/reorder-global", {
    session_ids: SIDEBAR_ORDER.map((t) => by[t].id),
  })
  await sleep(800)
}

// --- The launcher corner ---------------------------------------------------

async function clickBox(page, box, label) {
  if (!box) throw new Error(`no ${label}`)
  await page.mouse.click(box.x, box.y)
  await sleep(1200)
}

// The visible button a selector names, as a point to click: the corner renders
// on the sidebar and nowhere else on a computer, so the first visible one is it.
async function visibleButton(page, selector) {
  return page.evaluate((sel) => {
    const b = [...document.querySelectorAll(sel)].find(
      (x) => x.getBoundingClientRect().width > 0,
    )
    if (!b) return null
    const r = b.getBoundingClientRect()
    return { x: r.x + r.width / 2, y: r.y + r.height / 2 }
  }, selector)
}

// The New dialog ("Start something new"), which the collapsed rail's + opens, so
// the sidebar is collapsed first. Every scene runs in a fresh browser, so the
// collapse does not outlive the scene.
async function openLauncher(page) {
  const trigger = await visibleButton(page, '[data-sidebar="trigger"]')
  await clickBox(page, trigger, "sidebar collapse toggle")
  const plus = await visibleButton(page, 'button[aria-label="New…"]')
  await clickBox(page, plus, "collapsed rail's New… button")
}

// The corner's ▾ half, which opens its menu of every other way to start.
async function openLauncherMenu(page) {
  const box = await visibleButton(page, 'button[aria-label="More ways to start"]')
  await clickBox(page, box, "launcher corner's ▾ half")
}

// One entry of the corner's menu, by the creation list's id, so a title that is
// the start of another one cannot pick the wrong entry.
async function openLauncherEntry(page, rowId) {
  await openLauncherMenu(page)
  const box = await page.evaluate((id) => {
    const b = document.querySelector(`[role="menu"] [data-row-id="${id}"]`)
    if (!b) return null
    const r = b.getBoundingClientRect()
    return { x: r.x + r.width / 2, y: r.y + r.height / 2 }
  }, rowId)
  await clickBox(page, box, `launcher menu entry ${rowId}`)
}

// The corner's main half, which opens the New agent project picker.
async function openNewAgent(page) {
  const box = await page.evaluate(() => {
    const b = [...document.querySelectorAll('[data-sidebar="footer"] button')].find(
      (x) => x.textContent === "New agent…" && x.getBoundingClientRect().width > 0,
    )
    if (!b) return null
    const r = b.getBoundingClientRect()
    return { x: r.x + r.width / 2, y: r.y + r.height / 2 }
  })
  await clickBox(page, box, "launcher corner's New agent… half")
}

// --- Refusal guards --------------------------------------------------------
//
// A capture that shows the wrong thing is worse than one that never happened:
// the docs carry the picture and nobody looks at it again. Every scene states
// what its caption promises immediately before the shutter; a guard reads the
// live page and throws one sentence naming the scene and what was missing, and
// run.js writes no PNG for a scene whose guard threw.

// Set by run.js before each scene, so a refusal names its picture without every
// call site repeating it. Also clears the replay, which belongs to one scene.
let sceneUnderShot = "scene"
const setSceneName = (name) => {
  sceneUnderShot = name
  guardReplay = []
  guardsAsked = 0
  captureClip = null
}

function refuse(what) {
  // Which pass refused matters: a promise that held when written and broke by the
  // shutter is a different bug from one that never got there, and they read alike.
  const when = replaying ? " (asked again with the shutter open)" : ""
  throw refusal(`${sceneUnderShot}: ${what}${when}`)
}

// A refusal is a statement about the picture; anything else that goes wrong here
// (no Chromium, a selector that never appeared, a socket that died) is the tool
// failing, and a person reading the table needs to know which they are looking at.
function refusal(sentence) {
  const error = new Error(sentence)
  error.refusal = true
  return error
}

const isRefusal = (error) => Boolean(error && error.refusal)

// A guard is a question asked of a live page, and a page settles: a replay
// arrives, a menu finishes opening, a fixture prints its first line. So a guard
// waits a bounded while for its promise and refuses only when it never comes,
// saying what it saw last; the failures it exists for are still there at the end.
const GUARD_SETTLE_MS = 12000
const GUARD_POLL_MS = 500

async function settle(probe) {
  const deadline = Date.now() + GUARD_SETTLE_MS
  let problem = await probe()
  while (problem && Date.now() < deadline) {
    await sleep(GUARD_POLL_MS)
    problem = await probe()
  }
  if (problem) refuse(problem)
}

// Every guard a scene ran, so run.js can ask the same questions again with the
// shutter open. The scene's own call is not the last word: the capture happens
// after the scene returns, and the steps between (re-asserting the viewport,
// parking the animations) are page events a menu closes on.
let guardReplay = []
let guardsAsked = 0
let replaying = false

// Wraps a guard so calling it also records the question. The recording is
// suppressed while replaying, or a replay would grow the list it walks.
// `once: true` keeps a guard out of the replay for the rare question whose answer
// is SUPPOSED to change before the shutter: a scene that reads the terminal and
// then covers it with an overlay would otherwise be asked about the terminal.
function recorded(check) {
  return async (...args) => {
    await check(...args)
    const options = args[args.length - 1]
    const once = Boolean(options && typeof options === "object" && options.once)
    if (replaying) return
    guardsAsked += 1
    if (!once) guardReplay.push(() => check(...args))
  }
}

// How many questions this scene asked, the once-only ones included. Zero is a
// scene with nothing checking what it produces, which run.js refuses; a source
// scan for the word cannot tell a call from a mention in a comment.
const recordedGuardCount = () => guardsAsked

async function recheckGuards() {
  replaying = true
  try {
    for (const ask of guardReplay) await ask()
  } finally {
    replaying = false
  }
}

// Whitespace is normalized on both sides: the DOM's own line breaks and the
// spaces the UI puts between a glyph and its word are not differences a caption
// is about.
const flatten = (text) => (text || "").replace(/\s+/g, " ").trim()

// The frame the picture is cut from, set by run.js once the scene hands back its
// clip and null while the scene is still driving. "On screen" in a guard means
// IN THE PICTURE: an element sitting in the viewport but outside the crop is not
// in the picture the caption is about, and the viewport is the frame until the
// crop is known.
let captureClip = null
const setCaptureClip = (clip) => {
  captureClip = clip || null
}

// Every visible element matching a selector (and, when given, carrying a
// phrase), measured and clipped to the frame. One scan behind the text guards,
// so "visible" means the same thing to all of them.
//
// The rule is a real overlap rather than containment: an element wider than the
// crop (a diff editor the crop cuts a band out of) is in the picture, while one
// scrolled out of the viewport overlaps it by nothing.
const MIN_VISIBLE_PX = 4

async function visibleMatches(page, { selector = "*", needle = null, slack = null } = {}) {
  const frame = captureClip
  return page.evaluate(
    (sel, want, extra, box, minimum) => {
      const flat = (value) => (value || "").replace(/\s+/g, " ").trim()
      const phrase = want === null ? null : flat(want)
      const clip = box || { x: 0, y: 0, width: window.innerWidth, height: window.innerHeight }
      const out = []
      for (const el of document.querySelectorAll(sel)) {
        if (phrase !== null) {
          const own = flat(el.textContent)
          if (!own.includes(phrase)) continue
          if (extra !== null && own.length > phrase.length + extra) continue
        }
        const r = el.getBoundingClientRect()
        if (r.width < 1 || r.height < 1) continue
        const style = getComputedStyle(el)
        if (style.visibility === "hidden" || Number(style.opacity) < 0.05) continue
        const overlapWidth = Math.min(r.right, clip.x + clip.width) - Math.max(r.x, clip.x)
        const overlapHeight = Math.min(r.bottom, clip.y + clip.height) - Math.max(r.y, clip.y)
        if (overlapWidth < minimum || overlapHeight < minimum) continue
        out.push({ width: r.width, height: r.height, area: r.width * r.height })
      }
      return out
    },
    selector,
    needle,
    slack,
    frame,
    MIN_VISIBLE_PX,
  )
}

// The smallest visible element carrying a phrase, or null: the smallest one owns
// the text, since every ancestor up to <body> contains it too.
async function findText(page, text, selector) {
  const matches = await visibleMatches(page, { selector, needle: text })
  return matches.reduce((best, one) => (!best || one.area < best.area ? one : best), null)
}

// A phrase the caption promises, in the picture.
async function expectVisibleText(page, text, { selector = "*", what } = {}) {
  await settle(async () => {
    const found = await findText(page, text, selector)
    return found ? null : `${what || `the text "${flatten(text)}"`} is not in the picture`
  })
}

// A visible element, named by what it is rather than by its selector: a scene
// whose subject is a shape (a flap, a pill, an overlay) has no words of its own
// to look for.
async function expectVisible(page, selector, what) {
  await settle(async () => {
    const matches = await visibleMatches(page, { selector })
    return matches.length
      ? null
      : `${what} is not in the picture (nothing visible matches ${selector} inside the frame)`
  })
}

// A wide strip of chrome rather than an incidental mention of the same words:
// the sidebar row's pull-request chip carries the banner's own text at chip
// width, and a picture of the chip is not a picture of the banner.
//
// The WIDEST element that is about this text is the strip itself, not the span
// holding the title: every ancestor contains the words too, so an element saying
// much more than the phrase is a container rather than the banner.
const BANNER_SLACK = 80

async function expectBanner(page, text, { minWidth = 300, selector = "*", what } = {}) {
  await settle(() => bannerProblem(page, text, minWidth, selector, what))
}

async function bannerProblem(page, text, minWidth, selector, what) {
  const matches = await visibleMatches(page, { selector, needle: text, slack: BANNER_SLACK })
  const found = matches.reduce((best, one) => (!best || one.width > best.width ? one : best), null)
  if (!found) return `${what || `the banner reading "${flatten(text)}"`} is not in the picture`
  if (found.width < minWidth) {
    return `${what || `"${flatten(text)}"`} is only ${Math.round(found.width)}px wide, which is a chip rather than a banner`
  }
  return null
}

// What a field holds, which is its value rather than anything in the DOM.
async function expectFieldValue(page, selector, text) {
  await settle(async () => {
    const values = await page.evaluate(
      (sel) => [...document.querySelectorAll(sel)].map((el) => el.value || ""),
      selector,
    )
    if (values.some((value) => flatten(value).includes(flatten(text)))) return null
    return `no ${selector} holds "${flatten(text)}"; they hold ${JSON.stringify(values.map(flatten))}`
  })
}

// --- The pane --------------------------------------------------------------

// Every wording the pane's cover can carry. The card is matched on its button,
// not its words: an agent row's menu carries a sentence about taking over as
// ordinary prose.
const COVER_WORDINGS = [
  ["Attaching…", "the pane is still attaching"],
  ["Reconnecting…", "the pane is still reconnecting"],
  ["Launching terminal…", "the terminal has not come up"],
  ["Connection lost.", "the pane is showing the reconnect box"],
  ["Still waiting for the terminal's screen.", "the pane is showing the reconnect box"],
]

// Nothing is covering the terminal. `card` says the scene is ABOUT the take-over
// card, the one picture where the card is the subject; the spinner and the
// reconnect box are refused there too.
async function expectNoCover(page, { card = false } = {}) {
  await settle(() => coverProblem(page, card))
}

async function coverProblem(page, card) {
  const state = await page.evaluate((wordings) => {
    const flat = (value) => (value || "").replace(/\s+/g, " ").trim()
    const shown = (el) => {
      const r = el.getBoundingClientRect()
      if (r.width < 1 || r.height < 1) return false
      const style = getComputedStyle(el)
      return style.visibility !== "hidden" && Number(style.opacity) >= 0.05
    }
    // Scoped to the pane rather than the whole document: a toast, a tooltip or a
    // menu elsewhere can carry these words, and a guard that refuses a good
    // picture over one is a guard people turn off. The pane's own wrapper is the
    // scope where there is one; where the pane is not mounted (a dormant card, a
    // not-found screen, a phone) the document is, since the thing looked for IS
    // what replaced it.
    const container = document.querySelector('[data-testid="terminal-container"]')
    const root =
      document.querySelector('[data-testid="terminal-pane"]') ||
      (container && container.closest(".group.relative")) ||
      document.body
    const text = flat(root.textContent)
    const hit = wordings.find(([words]) => text.includes(flat(words))) || null
    const button = (label) =>
      [...root.querySelectorAll("button")].some((b) => flat(b.textContent) === label && shown(b))
    // The provider spinner names the provider, so it is a shape rather than a
    // fixed phrase.
    const starting = /\bStarting [^…]{1,40}…/.test(text)
    return {
      hit,
      starting,
      takeOver: button("Take over"),
      // A tab with no process behind it. Both surfaces that say so carry this
      // one button, which is also the only way out of them.
      dormant: button("Start session"),
      // The truthful screen for an address naming an agent that is gone: every
      // guard about a pane would pass because there is no pane.
      notFound: text.includes("Agent not found"),
    }
  }, COVER_WORDINGS)
  if (state.hit) return `${state.hit[1]} ("${state.hit[0]}" is on the pane)`
  if (state.starting) return "the provider is still starting; nothing has painted the pane yet"
  if (state.notFound) {
    return "the pane is the not-found screen; this scene is addressing an agent that is not in the workspace"
  }
  if (state.dormant) {
    return "the tab is dormant and the pane is its start-session card, not a session"
  }
  if (state.takeOver && !card) {
    return "the take-over card is covering the terminal; this scene never took the pty"
  }
  if (!state.takeOver && card) {
    return "this scene is about the take-over card and there is no card on the pane"
  }
  return null
}

// The terminal has something on it, measured off the picture rather than the
// socket: a pane that attached and painted nothing is what a screenshot must not
// carry. The reading is the fraction of pixels that differ from the commonest
// colour, the terminal's own background: a session that just came up paints a
// couple of percent, a blank pane none.
const PANE_INK_FLOOR = 0.004

async function expectPanePainted(page, { floor = PANE_INK_FLOOR } = {}) {
  await settle(() => paneProblem(page, floor))
}

async function paneProblem(page, floor) {
  const rect = await page.evaluate(() => {
    const el = document.querySelector('[data-testid="terminal-container"]')
    if (!el) return null
    const r = el.getBoundingClientRect()
    if (r.width < 8 || r.height < 8) return null
    return {
      x: Math.max(0, Math.round(r.x)),
      y: Math.max(0, Math.round(r.y)),
      width: Math.round(r.width),
      height: Math.round(r.height),
    }
  })
  if (!rect) {
    // Say what is there instead, so a refusal names the screen it met rather
    // than only the terminal it did not find.
    const seen = await page.evaluate(() => {
      const flat = (value) => (value || "").replace(/\s+/g, " ").trim()
      const pane = document.querySelector('[data-testid="terminal-pane"]')
      const text = flat((pane || document.querySelector("main") || document.body).innerText)
      return `${location.hash || "(no hash)"}; ${pane ? "the pane is mounted and reads" : "no pane is mounted; the page reads"} ${JSON.stringify(text.slice(0, 300))}`
    })
    return `there is no terminal on this page for the pane guard to read (${seen})`
  }
  // Without captureBeyondViewport a screenshot does not grow the page, which
  // would fire a window resize and close an open menu.
  // Wrapped rather than used as handed over: puppeteer answers with a plain
  // Uint8Array, which has none of Buffer's readers.
  const image = decodePng(Buffer.from(await page.screenshot({ clip: rect, captureBeyondViewport: false })))
  const { ratio, colors } = inkRatio(image)
  if (ratio >= floor) return null
  return `the terminal is blank: ${(ratio * 100).toFixed(3)}% of its pixels differ from the background (${colors} colours), under the ${(floor * 100).toFixed(3)}% floor`
}

// --- The artifact ----------------------------------------------------------

// The picture itself, once it exists. Every other guard reads the live page;
// this is the last word before the file is kept, and deliberately a weak claim:
// that the picture is not empty.
function expectCapturePainted(png, options) {
  const problem = captureProblem(png, options)
  if (problem) refuse(problem)
}

// --- The sidebar -----------------------------------------------------------

// One entry per agent row on screen, in document order, keyed on the row's own ⋯
// trigger and read off the wrapper that carries the row's highlight.
async function agentRowTexts(page) {
  return page.evaluate(() => {
    const flat = (value) => (value || "").replace(/\s+/g, " ").trim()
    return [...document.querySelectorAll('[aria-label="Session actions"]')]
      .map((trigger) => {
        let row = trigger
        while (row && !row.classList.contains("group/reveal")) row = row.parentElement
        return row
      })
      .filter((row) => row && row.getBoundingClientRect().height > 1)
      .map((row) => flat(row.textContent))
  })
}

// The agent rows the caption counts, in the order it counts them: the staging
// pins that order, and a sidebar sorted another way is a different screenshot.
async function expectRows(page, names) {
  await settle(async () => {
    const rows = await agentRowTexts(page)
    const shown = rows.length ? rows.map((row) => JSON.stringify(row)).join(" | ") : "no agent rows at all"
    if (rows.length !== names.length) {
      return `the sidebar shows ${rows.length} agent rows and the picture is of ${names.length}: ${shown}`
    }
    const wrong = names.findIndex((name, at) => !rows[at].includes(name))
    if (wrong !== -1) {
      return `the sidebar's row ${wrong + 1} is not ${names[wrong]}; the rows read ${shown}`
    }
    return null
  })
}

// The state word on one agent's row, which is what every scene about state is
// actually about.
async function expectStateWord(page, name, word) {
  await settle(async () => {
    const rows = await agentRowTexts(page)
    const row = rows.find((text) => text.includes(name))
    if (!row) return `there is no ${name} row on this page to read a state word off`
    if (row.includes(word)) return null
    return `the ${name} row does not read "${word}"; it reads ${JSON.stringify(row)}`
  })
}

// --- Menus and dialogs -----------------------------------------------------

// A menu is open, and it is the right one, named by an item only that menu has.
async function expectMenuOpen(page, itemText) {
  await settle(async () => {
    const menus = await page.evaluate(() => {
      const flat = (value) => (value || "").replace(/\s+/g, " ").trim()
      return [...document.querySelectorAll('[role="menu"]')]
        .filter((el) => el.getBoundingClientRect().height > 1)
        .map((el) => flat(el.textContent))
    })
    if (!menus.length) return `no menu is open; this scene is a picture of one offering "${itemText}"`
    if (menus.some((text) => text.includes(flatten(itemText)))) return null
    return `the open menu does not offer "${itemText}": ${menus.map((text) => JSON.stringify(text)).join(" | ")}`
  })
}

// A dialog is open, and it is the right one, named by its title.
async function expectDialogOpen(page, title) {
  await settle(async () => {
    const dialogs = await page.evaluate(() => {
      const flat = (value) => (value || "").replace(/\s+/g, " ").trim()
      return [...document.querySelectorAll('[role="dialog"]')]
        .filter((el) => el.getBoundingClientRect().height > 1)
        .map((el) => flat(el.textContent).slice(0, 200))
    })
    if (!dialogs.length) return `no dialog is open; this scene is a picture of "${title}"`
    if (dialogs.some((text) => text.includes(flatten(title)))) return null
    return `the open dialog is not "${title}": ${dialogs.map((text) => JSON.stringify(text)).join(" | ")}`
  })
}

module.exports = {
  closingRowTab,
  dockTerminals,
  growTerminalRow,
  ATTENTION_AGENT,
  ATTENTION_WORD,
  BASE,
  SIDEBAR_ORDER,
  DEFAULT_STAGING,
  displayOrder,
  armAttention,
  openLauncher,
  openLauncherEntry,
  openLauncherMenu,
  openNewAgent,
  openPhoneAgent,
  containerSh,
  stage,
  DESKTOP,
  PHONE,
  agents,
  api,
  boxOf,
  steadyBox,
  clearToasts,
  clickLabel,
  createAgent,
  clickText,
  devicePage,
  dismissNoPasswordBanner,
  // Every guard goes out recorded, so a scene's questions are asked again with
  // the shutter open rather than only where the scene wrote them. Not recorded:
  // it reads the artifact, once, when there is an artifact to read.
  expectCapturePainted,
  expectBanner: recorded(expectBanner),
  expectDialogOpen: recorded(expectDialogOpen),
  expectFieldValue: recorded(expectFieldValue),
  expectMenuOpen: recorded(expectMenuOpen),
  expectNoCover: recorded(expectNoCover),
  expectPanePainted: recorded(expectPanePainted),
  expectRows: recorded(expectRows),
  expectStateWord: recorded(expectStateWord),
  expectVisible: recorded(expectVisible),
  expectVisibleText: recorded(expectVisibleText),
  recheckGuards,
  freshen,
  get,
  goto,
  isRefusal,
  launch,
  measureInk,
  refusal,
  open,
  pinBannerTop,
  project,
  recordedGuardCount,
  setCaptureClip,
  setFixture,
  setSceneName,
  showAgent,
  sleep,
  takeOver,
}
