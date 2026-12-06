// Shared by the centring checks: open the Changes pane, read a row's parts, and
// say which of them sits off the row's vertical centre. Text is measured by the
// ink it draws, because a line box centred by its geometry can still put the
// glyphs a pixel or two above the row (the font's ascent carries the ink).
const H = require("./harness.js")

const TOLERANCE_PX = 1

// Page-side: what the row holding `wanted` shows, measured. Null until it is
// on screen, so a caller can wait for it.
function fileRow(wanted) {
  const box = (el) => {
    if (!el) return null
    const r = el.getBoundingClientRect()
    return { x: r.x, y: r.y, width: r.width, height: r.height }
  }
  const row = [...document.querySelectorAll('[role="row"][aria-level="2"]')].find((r) =>
    (r.textContent || "").includes(wanted),
  )
  if (!row) return null
  const name = row.querySelector('[data-truncate="start"]')
  const line = name && name.parentElement && name.parentElement.parentElement
  const figure =
    line &&
    [...line.children].find((el) => /font-mono/.test(el.className) && /text-xs/.test(el.className))
  return {
    row: box(row),
    name: box(name),
    figure: box(figure),
    checkbox: box(row.querySelector('[data-slot="checkbox"]')),
    ellipsis: box(row.querySelector('button[aria-label^="Actions for"]')),
    marker: box(row.querySelector('[role="img"][aria-label]')),
  }
}

// A folder whose children could not be read: a status marker, its message and
// its Retry button, with no checkbox anywhere in the row.
function failedRow(message) {
  const box = (el) => {
    if (!el) return null
    const r = el.getBoundingClientRect()
    return { x: r.x, y: r.y, width: r.width, height: r.height }
  }
  const row = [...document.querySelectorAll('[role="row"]')].find((r) =>
    (r.textContent || "").includes(message),
  )
  if (!row) return null
  return {
    row: box(row),
    marker: box(row.querySelector("svg")),
    text: box([...row.querySelectorAll("span")].find((el) => /min-w-0 flex-1/.test(el.className))),
    retry: box(row.querySelector("button")),
  }
}

function headingRow(wanted) {
  const box = (el) => {
    if (!el) return null
    const r = el.getBoundingClientRect()
    return { x: r.x, y: r.y, width: r.width, height: r.height }
  }
  const row = [...document.querySelectorAll('[role="row"][aria-level="1"]')].find((r) =>
    (r.textContent || "").includes(wanted),
  )
  if (!row) return null
  const word = row.querySelector("span.min-w-0.grow.truncate")
  return {
    row: box(row),
    word: box(word),
    recap: box(row.querySelector(`span[aria-label^="${wanted}"]`)),
    badge: box(row.querySelector('[data-slot="badge"]')),
  }
}

const fileParts = (info) => [
  ["the file name", info.name, true],
  ["the line counters", info.figure, true],
  ["the checkbox", info.checkbox, false],
  ["the ⋯ button", info.ellipsis, false],
]

const folderParts = (info) => [
  ["the folder name", info.name, true],
  ["the file count", info.figure, true],
  ["the checkbox", info.checkbox, false],
  ["the ⋯ button", info.ellipsis, false],
]

const markerParts = (info) => [
  ["the file name", info.name, true],
  ["the line counters", info.figure, true],
  ["the status marker", info.marker, false],
  ["the ⋯ button", info.ellipsis, false],
]

const failedParts = (info) => [
  ["the status marker", info.marker, false],
  ["the message", info.text, true],
  ["the Retry button", info.retry, false],
]

const headingParts = (info) => [
  ["the heading word", info.word, true],
  ["the line counters", info.recap, true],
  ["the count pill", info.badge, false],
]

// Opens the agent with its changed files on screen: the Changes pane on a
// computer, the full Changes screen on a phone's layout.
async function openChanges(dev, sessionId, { panePercent = null } = {}) {
  if (panePercent !== null) {
    // This context's own pane width, so a row with several figures does not wrap
    // the hidden second line while the pointer's reveal narrows the first one.
    await dev.page.evaluateOnNewDocument((percent) => {
      try {
        localStorage.setItem("dux:changes-pane-percent", String(percent))
      } catch {
        // Storage blocked; the pane keeps its default width.
      }
    }, panePercent)
  }
  await H.goto(dev, H.agentHash(sessionId))
  const layout = await dev.page.evaluate(() => document.documentElement.dataset.layout)
  if (layout === "phone") {
    const count = await H.waitFor(
      dev.page,
      () => {
        const button = document.querySelector('[data-testid="pane-changes-count"]')
        if (!button) return { ok: false, seen: "no changed-files button on the pane" }
        const r = button.getBoundingClientRect()
        const name = window.__checkNameOf(button)
        return r.width > 0 ? name : { ok: false, seen: `the changed-files button "${name}" is not shown` }
      },
      "the pane's changed-files button",
    )
    await H.press(dev, { name: `^${count}$`, selector: "button" })
  } else {
    await H.waitFor(
      dev.page,
      () => {
        if (document.querySelector('[role="row"][aria-level="1"]')) return true
        const button = [...document.querySelectorAll("button")].find((b) =>
          /^Show Changes pane/.test(b.getAttribute("aria-label") || ""),
        )
        if (!button) return { ok: false, seen: "no Changes rows and no Show Changes pane button" }
        button.click()
        return true
      },
      "the Changes pane to open",
    )
  }
  await H.waitFor(
    dev.page,
    () => document.querySelector('[role="row"][aria-level="1"]') !== null,
    "a Changes section heading",
  )
  await H.frames(dev.page)
}

// The row's centre and each part's centre in CSS pixels; text parts are read
// from the ink they draw rather than the box that holds the line.
async function centres(dev, info, parts) {
  const centre = (b) => b.y + b.height / 2
  const measured = []
  for (const [what, part, ink] of parts(info)) {
    if (!part) H.fail(`the ${what} is not on screen in this row`)
    measured.push({
      what,
      centre: ink ? (await H.inkCentre(dev, part, { what })).centre : centre(part),
    })
  }
  return { row: centre(info.row), parts: measured }
}

// A failure names every part that is off, and by how much, in one sentence.
function expectCentred(where, rowCentre, parts) {
  const off = parts
    .map(({ what, centre }) => ({ what, offset: centre - rowCentre }))
    .filter(({ offset }) => Math.abs(offset) > TOLERANCE_PX)
  if (off.length === 0) return
  const said = off
    .map(
      ({ what, offset }) =>
        `${what} sits ${Math.abs(offset).toFixed(1)}px ${offset < 0 ? "above" : "below"} the row's centre`,
    )
    .join(", and ")
  H.fail(`${where}: ${said}; each must sit within ${TOLERANCE_PX}px of the row's centre`)
}

// A real pointer move onto the row and back off it, waited out through the
// hover transition so a measurement never lands mid-fade.
async function hoverRow(dev, row) {
  await H.frames(dev.page)
  await dev.page.mouse.move(row.x + Math.min(60, row.width / 2), row.y + row.height / 2)
  await H.sleep(300)
  await H.frames(dev.page)
}

async function restRow(dev) {
  await dev.page.mouse.move(1, 1)
  await H.sleep(300)
  await H.frames(dev.page)
}

// Makes the next folder expansion fail with a short message and returns it.
async function failFolderChildren(dev, message = "Unreadable folder.") {
  await dev.page.setRequestInterception(true)
  dev.page.on("request", (request) => {
    if (request.url().includes("/changes/children")) {
      request.respond({ status: 500, contentType: "text/plain", body: message })
    } else {
      request.continue()
    }
  })
  return message
}

module.exports = {
  centres,
  expectCentred,
  failedParts,
  failedRow,
  failFolderChildren,
  fileParts,
  fileRow,
  folderParts,
  headingParts,
  headingRow,
  hoverRow,
  markerParts,
  openChanges,
  restRow,
}
