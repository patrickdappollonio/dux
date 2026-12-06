// Shared by the centring checks: open the Changes pane, read a row's parts, and
// say which part sits off the row's vertical centre or has letters cut off.
//
// A text part is centred by its cap band, the span from its baseline up to the
// height of a capital: every name has it whatever letters it holds, so a name
// with descenders and one without land on the same line, and descenders hang
// below it as in any line of type. Whether letters are drawn whole is read from
// layout: each character's glyph bounds (the font's own, measured with the
// element's font) against every box above it that clips vertically.
const H = require("./harness.js")

const TOLERANCE_PX = 1
// A glyph may poke this far past a clipping edge before it counts as cut.
const CUT_SLACK_PX = 0.5
const WORKTREE = "/data/dux/worktrees/demo-api/fix-login-redirect"

// Page-side, installed once per page: what one text part of a row draws. The
// baseline comes from a zero-size inline box placed before the first letter
// and taken out again in the same task.
function installRowText() {
  const ctx = document.createElement("canvas").getContext("2d")
  const describe = (el, part) => {
    if (el === part) return "its own box"
    const label = el.getAttribute("role") || el.tagName.toLowerCase()
    return `the ${label} around it (${(el.className && String(el.className).split(/\s+/).slice(0, 4).join(" ")) || "no class"})`
  }
  window.__rowText = (el) => {
    if (!el) return null
    const r = el.getBoundingClientRect()
    const box = { x: r.x, y: r.y, width: r.width, height: r.height }
    const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT, {
      acceptNode: (n) => (n.data.trim() ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_SKIP),
    })
    const nodes = []
    for (let n = walker.nextNode(); n; n = walker.nextNode()) nodes.push(n)
    if (nodes.length === 0) return { box, text: "", baseline: null }
    const host = nodes[0].parentElement
    const probe = document.createElement("span")
    probe.style.cssText = "display:inline-block;width:0;height:0;margin:0;padding:0;border:0;vertical-align:baseline"
    host.insertBefore(probe, nodes[0])
    const baseline = probe.getBoundingClientRect().bottom
    probe.remove()
    ctx.font = getComputedStyle(host).font
    const capHeight = ctx.measureText("H").actualBoundingBoxAscent

    let clipTop = -Infinity
    let clipBottom = Infinity
    let clipLeft = -Infinity
    let clipRight = Infinity
    let topBy = null
    let bottomBy = null
    for (let a = el; a; a = a.parentElement) {
      const s = getComputedStyle(a)
      const ar = a.getBoundingClientRect()
      if (s.overflowY !== "visible") {
        const top = ar.top + a.clientTop
        const bottom = top + a.clientHeight
        if (top > clipTop) {
          clipTop = top
          topBy = describe(a, el)
        }
        if (bottom < clipBottom) {
          clipBottom = bottom
          bottomBy = describe(a, el)
        }
      }
      if (s.overflowX !== "visible") {
        clipLeft = Math.max(clipLeft, ar.left + a.clientLeft)
        clipRight = Math.min(clipRight, ar.left + a.clientLeft + a.clientWidth)
      }
      if (a.getAttribute("role") === "row") break
    }

    // Letters scrolled out sideways by the ellipsis are not drawn; every other
    // letter's glyph must fit between the vertical clipping edges.
    let inkTop = Infinity
    let inkBottom = -Infinity
    let highest = ""
    let lowest = ""
    for (const node of nodes) {
      ctx.font = getComputedStyle(node.parentElement).font
      let offset = 0
      for (const ch of Array.from(node.data)) {
        const range = document.createRange()
        range.setStart(node, offset)
        range.setEnd(node, offset + ch.length)
        offset += ch.length
        const cr = range.getBoundingClientRect()
        if (cr.width === 0 || cr.right <= clipLeft || cr.left >= clipRight || !ch.trim()) continue
        const m = ctx.measureText(ch)
        if (baseline - m.actualBoundingBoxAscent < inkTop) {
          inkTop = baseline - m.actualBoundingBoxAscent
          highest = ch
        }
        if (baseline + m.actualBoundingBoxDescent > inkBottom) {
          inkBottom = baseline + m.actualBoundingBoxDescent
          lowest = ch
        }
      }
    }
    const marks = [...el.querySelectorAll("mark")].flatMap((mark) =>
      [...mark.getClientRects()]
        .filter((mr) => mr.right > clipLeft && mr.left < clipRight)
        .map((mr) => ({ top: mr.top, bottom: mr.bottom, text: mark.textContent })),
    )
    const whole = document.createRange()
    whole.selectNodeContents(el)
    return {
      box,
      text: el.textContent,
      truncated: whole.getBoundingClientRect().width > clipRight - clipLeft + 1,
      baseline,
      capCentre: baseline - capHeight / 2,
      inkTop,
      inkBottom,
      highest,
      lowest,
      marks,
      // Null where nothing clips that side; JSON would turn an infinity into null anyway.
      clip: {
        top: Number.isFinite(clipTop) ? clipTop : null,
        bottom: Number.isFinite(clipBottom) ? clipBottom : null,
        topBy,
        bottomBy,
      },
    }
  }
}

// Page-side: what the row holding `wanted` shows, measured. Null until it is
// on screen, so a caller can wait for it. `figures` are every item on the row's
// line after the name, each with whether the line shows it.
function fileRow(wanted) {
  const box = (el) => {
    if (!el) return null
    const r = el.getBoundingClientRect()
    return { x: r.x, y: r.y, width: r.width, height: r.height }
  }
  const row = [...document.querySelectorAll('[role="row"][aria-level]')].find(
    (r) => r.getAttribute("aria-level") !== "1" && (r.textContent || "").includes(wanted),
  )
  if (!row) return null
  const name = row.querySelector('[data-truncate="start"]')
  const nameBox = name && name.parentElement
  const line = nameBox && nameBox.parentElement
  if (!line) return null
  const lineBox = line.getBoundingClientRect()
  const figures = [...line.children]
    .filter((el) => el !== nameBox)
    .map((el) => {
      const r = el.getBoundingClientRect()
      const shown = r.bottom > lineBox.top && r.top < lineBox.bottom
      const whole = r.top >= lineBox.top - 0.5 && r.bottom <= lineBox.bottom + 0.5
      return { ...window.__rowText(el), shown, whole }
    })
  return {
    row: box(row),
    line: box(line),
    name: window.__rowText(name),
    figures,
    figure: figures.find((f) => f.shown) || null,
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
    text: window.__rowText([...row.querySelectorAll("span")].find((el) => /min-w-0 flex-1/.test(el.className))),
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
  return {
    row: box(row),
    word: window.__rowText(row.querySelector("span.min-w-0.grow")),
    recap: window.__rowText(row.querySelector(`span[aria-label^="${wanted}"]`)),
    badge: box(row.querySelector('[data-slot="badge"]')),
  }
}

// [what, part, text]: a text part is centred by its cap band and must be drawn
// whole; any other part is centred by its box.
const shownFigures = (info, what) =>
  info.figures.filter((f) => f.shown).map((f, i) => [i === 0 ? what : `the figure "${f.text}"`, f, true])

const fileParts = (info) => [
  ["the file name", info.name, true],
  ...shownFigures(info, "the line counters"),
  ["the checkbox", info.checkbox, false],
  ["the ⋯ button", info.ellipsis, false],
]

const folderParts = (info) => [
  ["the folder name", info.name, true],
  ...shownFigures(info, "the file count"),
  ["the checkbox", info.checkbox, false],
  ["the ⋯ button", info.ellipsis, false],
]

const markerParts = (info) => [
  ["the file name", info.name, true],
  ...shownFigures(info, "the line counters"),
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

// Untracked files and folders the checks add to fix-login-redirect, each named
// `checks-centring…` so the runner can find and remove what a check left.
async function addToWorkspace(ctx, sessionId, script, wanted) {
  ctx.after(async () => {
    H.lib.containerSh(`rm -rf ${WORKTREE}/checks-centring*`)
    await H.lib.api("POST", `/api/v1/sessions/${sessionId}/git/refresh-changes`).catch(() => {})
  })
  H.lib.containerSh(`cd ${WORKTREE} && ${script}`)
  await H.lib.api("POST", `/api/v1/sessions/${sessionId}/git/refresh-changes`)
  await H.until(
    async () => {
      const changes = await H.lib.get(`/api/v1/sessions/${sessionId}/changes`)
      const paths = (changes.unstaged || []).map((file) => file.path)
      return wanted.every((path) => paths.includes(path))
    },
    `${wanted.join(", ")} to appear in the Changes pane`,
    { timeout: 10000 },
  )
}

// Opens the agent with its changed files on screen: the Changes pane on a
// computer, the full Changes screen on a phone's layout.
async function openChanges(dev, sessionId, { panePercent = null } = {}) {
  if (panePercent !== null) {
    await dev.page.evaluateOnNewDocument((percent) => {
      try {
        localStorage.setItem("dux:changes-pane-percent", String(percent))
      } catch {
        // Storage blocked; the pane keeps its default width.
      }
    }, panePercent)
  }
  await H.goto(dev, H.agentHash(sessionId))
  await dev.page.evaluate(installRowText)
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
  await dev.page.evaluate(() => document.fonts.ready)
  await H.frames(dev.page)
}

// Narrows the list with the pane's filter, so matches are highlighted in names.
async function filterChanges(dev, text) {
  const input = await dev.page.waitForSelector('input[placeholder="Filter changed files…"]', { timeout: 5000 })
  await input.type(text)
  await H.sleep(300)
  await H.frames(dev.page)
}

// The row's centre and each part's centre in CSS pixels.
function centres(info, parts) {
  const centre = (b) => b.y + b.height / 2
  const measured = []
  for (const [what, part, text] of parts(info)) {
    if (!part) H.fail(`the ${what} is not on screen in this row`)
    if (text && part.baseline === null) H.fail(`${what} draws no text, so its line cannot be measured`)
    measured.push({ what, centre: text ? part.capCentre : centre(part.box || part) })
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

// Fails when any text part has letters, or a match highlight, past a box that
// clips it vertically, or when a figure the line wraps is left half shown.
function expectWhole(where, info, parts) {
  const cut = []
  for (const [what, part, text] of parts(info)) {
    if (!text || !part || part.baseline === null) continue
    const { clip } = part
    const above = (top) => clip.top !== null && top < clip.top - CUT_SLACK_PX
    const below = (bottom) => clip.bottom !== null && bottom > clip.bottom + CUT_SLACK_PX
    if (above(part.inkTop)) {
      cut.push(
        `${what} "${part.text}" loses the top of "${part.highest}" by ${(clip.top - part.inkTop).toFixed(1)}px to ${clip.topBy}`,
      )
    }
    if (below(part.inkBottom)) {
      cut.push(
        `${what} "${part.text}" loses the bottom of "${part.lowest}" by ${(part.inkBottom - clip.bottom).toFixed(1)}px to ${clip.bottomBy}`,
      )
    }
    for (const mark of part.marks) {
      if (above(mark.top)) cut.push(`the highlight on "${mark.text}" in ${what} loses its top to ${clip.topBy}`)
      if (below(mark.bottom)) cut.push(`the highlight on "${mark.text}" in ${what} loses its bottom to ${clip.bottomBy}`)
    }
  }
  for (const figure of info.figures || []) {
    if (figure.shown && !figure.whole) {
      cut.push(`the figure "${figure.text}" is half shown on the row's line, neither on it nor hidden below it`)
    }
  }
  if (cut.length > 0) H.fail(`${where}: ${cut.join("; ")}`)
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

// Measures one row at rest and, unless `rest` only, pointed at, and fails on
// any part off centre or any letter cut off.
async function expectRow(dev, { where, read, arg, label, parts, restOnly = false }) {
  const row = await H.waitFor(dev.page, read, label, { arg })
  await restRow(dev)
  const atRest = await H.waitFor(dev.page, read, label, { arg })
  expectWhole(`${where}, ${label}, with the pointer off the row`, atRest, parts)
  const rest = centres(atRest, parts)
  expectCentred(`${where}, ${label}, with the pointer off the row`, rest.row, rest.parts)
  if (restOnly) return atRest
  await hoverRow(dev, row.row)
  const pointed = await H.waitFor(dev.page, read, `${label} while pointed at`, { arg })
  expectWhole(`${where}, ${label}, with the pointer over the row`, pointed, parts)
  const hovered = centres(pointed, parts)
  expectCentred(`${where}, ${label}, with the pointer over the row`, hovered.row, hovered.parts)
  await restRow(dev)
  return atRest
}

// Makes the next folder expansion fail with a short message and returns it.
async function failFolderChildren(dev, message = "No typing_dir.") {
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

const DEVICES = [
  ["on a computer", { scale: 2 }],
  ["at phone width", { width: 390, height: 844, scale: 2 }],
]

module.exports = {
  DEVICES,
  addToWorkspace,
  centres,
  expectCentred,
  expectRow,
  expectWhole,
  failedParts,
  failedRow,
  failFolderChildren,
  fileParts,
  fileRow,
  filterChanges,
  folderParts,
  headingParts,
  headingRow,
  hoverRow,
  markerParts,
  openChanges,
  restRow,
}
