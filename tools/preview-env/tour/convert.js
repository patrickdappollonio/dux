// Turns a recording from tui-driver.js into the two things made from it: the
// recording the home page plays, and the still that README.md and the site show.
//
//   node convert.js <tour.frames.json> <website tour.json> <still.svg>
//
// The recording is kept as styled cells, not bytes: each frame lists only the rows
// that changed, as runs of [style, text], so the page needs no terminal emulator.
const fs = require("fs")
const path = require("path")

const [framesPath, tourPath, svgPath] = process.argv.slice(2)
if (!framesPath || !tourPath || !svgPath) {
  console.error("usage: node convert.js <tour.frames.json> <tour.json> <still.svg>")
  process.exit(64)
}

// The colours tui-shot.js gives xterm, so the tour and the docs' screenshots agree.
const BACKGROUND = "#0d1117"
const FOREGROUND = "#ffffff"
// xterm.js's own 16-colour palette, for the few cells that use one.
const ANSI = [
  "#2e3436", "#cc0000", "#4e9a06", "#c4a000", "#3465a4", "#75507b", "#06989a", "#d3d7cf",
  "#555753", "#ef2929", "#8ae234", "#fce94f", "#729fcf", "#ad7fa8", "#34e2e2", "#eeeeec",
]
// A pause longer than this while the journey waited on the app plays at this length.
const LONGEST_PAUSE_MS = 1600
// How long the last frame holds before the tour starts again.
const END_HOLD_MS = 3000

// The block characters the terminal UI uses, as the part of the cell each fills:
// [left, top, right, bottom] in fractions of a cell.
const BLOCKS = {
  "█": [0, 0, 1, 1],
  "▀": [0, 0, 1, 0.5],
  "▄": [0, 0.5, 1, 1],
  "▌": [0, 0, 0.5, 1],
  "▐": [0.5, 0, 1, 1],
  "▍": [0, 0, 0.375, 1],
  "▎": [0, 0, 0.25, 1],
  "▏": [0, 0, 0.125, 1],
}

const BOLD = 1
const ITALIC = 2
const UNDERLINE = 4
const STRIKE = 8

const hex = (r, g, b) => `#${[r, g, b].map((v) => v.toString(16).padStart(2, "0")).join("")}`

function paletteColor(index) {
  if (index < 16) return ANSI[index]
  if (index < 232) {
    const levels = [0, 95, 135, 175, 215, 255]
    const i = index - 16
    return hex(levels[Math.floor(i / 36)], levels[Math.floor(i / 6) % 6], levels[i % 6])
  }
  const gray = 8 + 10 * (index - 232)
  return hex(gray, gray, gray)
}

function mix(a, b, weight) {
  const channels = (color) => [1, 3, 5].map((at) => parseInt(color.slice(at, at + 2), 16))
  const [x, y] = [channels(a), channels(b)]
  return hex(...x.map((value, i) => Math.round(value * weight + y[i] * (1 - weight))))
}

// One SGR parameter list applied to the pen. Both separators are read, since an
// extended colour may come as 38;2;r;g;b or 38:2::r:g:b.
function applySgr(pen, parameters) {
  const groups = parameters === "" ? [["0"]] : parameters.split(";").map((group) => group.split(":"))
  for (let i = 0; i < groups.length; i++) {
    const group = groups[i]
    const code = Number(group[0] || 0)
    const extended = (target) => {
      let values
      if (group.length > 1) {
        values = group.slice(1)
      } else {
        const mode = groups[i + 1] && groups[i + 1][0]
        const count = mode === "2" ? 4 : mode === "5" ? 2 : 1
        values = groups.slice(i + 1, i + 1 + count).map((g) => g[0])
        i += count
      }
      if (values[0] === "2") pen[target] = hex(...values.slice(-3).map(Number))
      else if (values[0] === "5") pen[target] = paletteColor(Number(values[1]))
    }
    if (code === 0) Object.assign(pen, freshPen())
    else if (code === 1) pen.bold = true
    else if (code === 2) pen.dim = true
    else if (code === 3) pen.italic = true
    else if (code === 4) pen.underline = group[1] !== "0"
    else if (code === 7) pen.inverse = true
    else if (code === 8) pen.hidden = true
    else if (code === 9) pen.strike = true
    else if (code === 21 || code === 22) pen.bold = pen.dim = false
    else if (code === 23) pen.italic = false
    else if (code === 24) pen.underline = false
    else if (code === 27) pen.inverse = false
    else if (code === 28) pen.hidden = false
    else if (code === 29) pen.strike = false
    else if (code >= 30 && code <= 37) pen.fg = ANSI[code - 30]
    else if (code === 38) extended("fg")
    else if (code === 39) pen.fg = null
    else if (code >= 40 && code <= 47) pen.bg = ANSI[code - 40]
    else if (code === 48) extended("bg")
    else if (code === 49) pen.bg = null
    else if (code >= 90 && code <= 97) pen.fg = ANSI[code - 90 + 8]
    else if (code >= 100 && code <= 107) pen.bg = ANSI[code - 100 + 8]
  }
}

function freshPen() {
  return { fg: null, bg: null, bold: false, dim: false, italic: false, underline: false, inverse: false, hidden: false, strike: false }
}

// What a pen paints, with inverse, dim and hidden resolved to plain colours; null
// is the terminal's own colour.
function resolve(pen) {
  let fg = pen.fg
  let bg = pen.bg
  if (pen.inverse) {
    ;[fg, bg] = [bg || BACKGROUND, fg || FOREGROUND]
  }
  if (pen.dim) fg = mix(fg || FOREGROUND, bg || BACKGROUND, 0.5)
  if (pen.hidden) fg = bg || BACKGROUND
  const flags = (pen.bold ? BOLD : 0) | (pen.italic ? ITALIC : 0) | (pen.underline ? UNDERLINE : 0) | (pen.strike ? STRIKE : 0)
  return [fg, bg, flags]
}

// A screen from `tmux capture-pane -e -N`: rows of cells, each a character and a style.
function parseScreen(ansi, columns, rows) {
  const lines = ansi.split("\n")
  if (lines.length !== rows) throw new Error(`a frame has ${lines.length} rows; the recording has ${rows}`)
  const pen = freshPen()
  return lines.map((line) => {
    const cells = []
    for (let at = 0; at < line.length; ) {
      if (line[at] === "\x1b") {
        const sgr = /^\x1b\[([0-9;:]*)m/.exec(line.slice(at))
        if (sgr) {
          applySgr(pen, sgr[1])
          at += sgr[0].length
          continue
        }
        const other = /^\x1b(\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(\x07|\x1b\\)|.)/.exec(line.slice(at))
        at += other ? other[0].length : 1
        continue
      }
      const character = String.fromCodePoint(line.codePointAt(at))
      at += character.length
      cells.push([character, resolve(pen)])
    }
    while (cells.length < columns) cells.push([" ", [null, null, 0]])
    return cells.slice(0, columns)
  })
}

const recording = JSON.parse(fs.readFileSync(framesPath, "utf8"))
const { columns, rows, poster } = recording
if (!recording.frames.length) throw new Error("the recording has no frames")
if (!Number.isInteger(poster) || !recording.frames[poster]) throw new Error("the recording names no poster frame")

const styles = [[null, null, 0]]
const styleIndex = new Map([[JSON.stringify(styles[0]), 0]])
function styleOf(style) {
  const key = JSON.stringify(style)
  if (!styleIndex.has(key)) {
    styleIndex.set(key, styles.length)
    styles.push(style)
  }
  return styleIndex.get(key)
}

// A row as [style, text, style, text, ...], without the plain blanks it ends on.
function encodeRow(cells) {
  let end = cells.length
  while (end > 0 && cells[end - 1][0] === " " && styleOf(cells[end - 1][1]) === 0) end--
  const runs = []
  for (let i = 0; i < end; i++) {
    const style = styleOf(cells[i][1])
    if (runs.length && runs[runs.length - 2] === style) runs[runs.length - 1] += cells[i][0]
    else runs.push(style, cells[i][0])
  }
  return runs
}

const screens = recording.frames.map((frame) => parseScreen(frame.ansi, columns, rows))
const encoded = screens.map((screen) => screen.map(encodeRow))
const frames = []
let duration = 0
encoded.forEach((screen, i) => {
  const frame = recording.frames[i]
  const delay = i === 0 ? 0 : Math.min(frame.t - recording.frames[i - 1].t, LONGEST_PAUSE_MS)
  duration += delay
  const changed = []
  screen.forEach((runs, row) => {
    if (i === 0 || JSON.stringify(runs) !== JSON.stringify(encoded[i - 1][row])) changed.push([row, runs])
  })
  frames.push([delay, changed, frame.cursor])
})

// The journey names what its still must show; a tour that went wrong still records.
const journey = require(path.join(__dirname, "journey.js"))
const posterText = screens[poster].map((cells) => cells.map((cell) => cell[0]).join("")).join("\n")
const fold = (text) => text.replace(/ {2,}/g, " ")
const missing = (journey.expectText || []).filter((needle) => !fold(posterText).includes(fold(needle)))
if (missing.length) {
  console.error(`the tour's still does not show ${missing.map((n) => JSON.stringify(n)).join(", ")}\n\n${posterText}`)
  process.exit(65)
}

const tour = {
  format: 1,
  columns,
  rows,
  background: BACKGROUND,
  foreground: FOREGROUND,
  duration,
  endHold: END_HOLD_MS,
  poster,
  styles,
  frames,
}
fs.mkdirSync(path.dirname(tourPath), { recursive: true })
fs.writeFileSync(tourPath, `${JSON.stringify(tour)}\n`)
fs.writeFileSync(svgPath, renderSvg(screens[poster]))
console.log(`wrote ${tourPath} (${frames.length} frames, ${(duration / 1000).toFixed(1)} s, ${fs.statSync(tourPath).size} bytes)`)
console.log(`wrote ${svgPath} (frame ${poster}, ${fs.statSync(svgPath).size} bytes)`)

// The still as an SVG of the same cells: backgrounds as rectangles, text as runs
// stretched to their cell width, and line-drawing characters drawn as lines, so
// the panes join up in whatever monospace face the viewer has.
function renderSvg(screen) {
  const CELL_W = 9
  const CELL_H = 19
  const FONT = 15
  const PAD = 18
  const width = columns * CELL_W + 2 * PAD
  const height = rows * CELL_H + 2 * PAD
  const escape = (text) => text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;")
  const rects = []
  const texts = []
  const strokes = new Map()
  const stroke = (color, d) => strokes.set(color, `${strokes.get(color) || ""}${d}`)

  screen.forEach((cells, row) => {
    const y = PAD + row * CELL_H
    let col = 0
    while (col < columns) {
      const bg = cells[col][1][1]
      let end = col + 1
      while (end < columns && cells[end][1][1] === bg) end++
      if (bg) rects.push(`<rect x="${PAD + col * CELL_W}" y="${y}" width="${(end - col) * CELL_W}" height="${CELL_H}" fill="${bg}"/>`)
      col = end
    }
    col = 0
    while (col < columns) {
      const [character, [fg, , flags]] = cells[col]
      const color = fg || FOREGROUND
      const block = BLOCKS[character]
      if (block) {
        const [left, top, right, bottom] = block
        rects.push(
          `<rect x="${PAD + (col + left) * CELL_W}" y="${y + top * CELL_H}" width="${(right - left) * CELL_W}" height="${(bottom - top) * CELL_H}" fill="${color}"/>`,
        )
        col++
        continue
      }
      if (drawLine(character, PAD + col * CELL_W, y, CELL_W, CELL_H, (d) => stroke(color, d))) {
        col++
        continue
      }
      if (character === " ") {
        col++
        continue
      }
      let end = col + 1
      while (
        end < columns &&
        JSON.stringify([cells[end][1][0], cells[end][1][2]]) === JSON.stringify([fg, flags]) &&
        !BLOCKS[cells[end][0]] &&
        !drawLine(cells[end][0], 0, 0, 1, 1, () => {})
      ) end++
      let text = cells.slice(col, end).map((cell) => cell[0]).join("")
      const trimmed = text.replace(/ +$/, "")
      end -= text.length - trimmed.length
      text = trimmed
      const style = [
        fg ? `fill="${fg}"` : "",
        flags & BOLD ? 'font-weight="bold"' : "",
        flags & ITALIC ? 'font-style="italic"' : "",
        flags & (UNDERLINE | STRIKE) ? `text-decoration="${flags & UNDERLINE ? "underline" : "line-through"}"` : "",
      ].filter(Boolean).join(" ")
      texts.push(
        `<text x="${PAD + col * CELL_W}" y="${y + CELL_H * 0.76}" textLength="${(end - col) * CELL_W}" lengthAdjust="spacingAndGlyphs"${style ? ` ${style}` : ""}>${escape(text)}</text>`,
      )
      col = end
    }
  })

  const paths = [...strokes].map(([color, d]) => `<path d="${d}" stroke="${color}" fill="none" stroke-width="1"/>`)
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}" role="img" aria-label="The dux terminal UI">
<rect width="100%" height="100%" rx="6" fill="${BACKGROUND}"/>
${rects.join("\n")}
${paths.join("\n")}
<g font-family="'Dux Mono', 'JetBrains Mono', 'SF Mono', Menlo, Consolas, 'DejaVu Sans Mono', 'Liberation Mono', monospace" font-size="${FONT}" fill="${FOREGROUND}" xml:space="preserve">
${texts.join("\n")}
</g>
</svg>
`
}

// The box-drawing characters the terminal UI uses, as path data through
// the cell's middle; false for any other character.
function drawLine(character, x, y, w, h, draw) {
  const cx = x + Math.floor(w / 2) + 0.5
  const cy = y + Math.floor(h / 2) + 0.5
  const r = Math.min(w, h) / 2
  const left = `M${x} ${cy}H${cx}`
  const right = `M${cx} ${cy}H${x + w}`
  const up = `M${cx} ${y}V${cy}`
  const down = `M${cx} ${cy}V${y + h}`
  const shapes = {
    "─": left + right,
    "│": up + down,
    "┌": right + down,
    "┐": left + down,
    "└": up + right,
    "┘": up + left,
    "├": up + down + right,
    "┤": up + down + left,
    "┬": left + right + down,
    "┴": left + right + up,
    "┼": left + right + up + down,
    "╭": `M${x + w} ${cy}H${cx + r}A${r} ${r} 0 0 0 ${cx} ${cy + r}V${y + h}`,
    "╮": `M${x} ${cy}H${cx - r}A${r} ${r} 0 0 1 ${cx} ${cy + r}V${y + h}`,
    "╰": `M${cx} ${y}V${cy - r}A${r} ${r} 0 0 0 ${cx + r} ${cy}H${x + w}`,
    "╯": `M${cx} ${y}V${cy - r}A${r} ${r} 0 0 1 ${cx - r} ${cy}H${x}`,
  }
  if (shapes[character]) {
    draw(shapes[character])
    return true
  }
  return false
}
