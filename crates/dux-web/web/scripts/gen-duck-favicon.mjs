// Manual regenerator: `npm i --no-save jimp potrace && node scripts/gen-duck-favicon.mjs`.
// potrace is nondeterministic; inspect output visually (`duckPath.test.ts` checks shape only).

import { createRequire } from "node:module"
import { fileURLToPath } from "node:url"
import { dirname, join } from "node:path"
import { readFile, writeFile } from "node:fs/promises"
import { Jimp } from "jimp"

const require = createRequire(import.meta.url)
const potrace = require("potrace")

const here = dirname(fileURLToPath(import.meta.url))
const webRoot = join(here, "..")
const logoPath = join(webRoot, "public", "dux-logo.png")
const faviconPngPath = join(webRoot, "public", "favicon.png")
const faviconTsPath = join(webRoot, "src", "lib", "favicon.ts")

const CANVAS = 512 // matches DUCK_VIEWBOX in src/lib/favicon.ts
const FAVICON_SIZE = 128
const ALPHA_MIN = 128
const LUMA_MIN = 70 // separates lit body from dark ink (beak, eyes, bowtie)

function luminance(r, g, b) {
  return 0.299 * r + 0.587 * g + 0.114 * b
}

function alphaBounds(img) {
  const { width, height, data } = img.bitmap
  let minX = width,
    minY = height,
    maxX = 0,
    maxY = 0
  img.scan(0, 0, width, height, (x, y, idx) => {
    if (data[idx + 3] > 10) {
      if (x < minX) minX = x
      if (y < minY) minY = y
      if (x > maxX) maxX = x
      if (y > maxY) maxY = y
    }
  })
  return { x: minX, y: minY, w: maxX - minX + 1, h: maxY - minY + 1 }
}

// Pads the cropped duck to a square so resizing preserves its aspect ratio.
function squareDuck(img) {
  const b = alphaBounds(img)
  const cropped = img.clone().crop({ x: b.x, y: b.y, w: b.w, h: b.h })
  const side = Math.max(b.w, b.h)
  const square = new Jimp({ width: side, height: side, color: 0x00000000 })
  square.composite(
    cropped,
    Math.floor((side - b.w) / 2),
    Math.floor((side - b.h) / 2),
  )
  return square
}

async function main() {
  const logo = await Jimp.read(logoPath)
  const square = squareDuck(logo)

  const favicon = square.clone().resize({ w: FAVICON_SIZE, h: FAVICON_SIZE })
  await writeFile(faviconPngPath, await favicon.getBuffer("image/png"))

  // Trace lit body pixels only (black on white) so dark ink on the opaque
  // body reads as negative space in potrace's even-odd path.
  const duck = square.clone().resize({ w: CANVAS, h: CANVAS })
  const mask = new Jimp({ width: CANVAS, height: CANVAS, color: 0xffffffff })
  duck.scan(0, 0, CANVAS, CANVAS, (x, y, idx) => {
    const d = duck.bitmap.data
    const r = d[idx],
      g = d[idx + 1],
      b = d[idx + 2],
      a = d[idx + 3]
    if (a > ALPHA_MIN && luminance(r, g, b) >= LUMA_MIN) {
      const m = mask.bitmap.data
      m[idx] = 0
      m[idx + 1] = 0
      m[idx + 2] = 0
      m[idx + 3] = 255
    }
  })

  const maskBuf = await mask.getBuffer("image/png")
  const svg = await new Promise((resolve, reject) => {
    potrace.trace(
      maskBuf,
      { turdSize: 40, optTolerance: 0.4, threshold: 128 },
      (err, out) => (err ? reject(err) : resolve(out)),
    )
  })

  const match = svg.match(/ d="([^"]+)"/)
  if (!match) {
    throw new Error("potrace produced no path: check the mask/threshold")
  }
  const duckPath = match[1].trim()
  if (!duckPath.startsWith("M")) {
    throw new Error(`traced path does not start with a moveto: ${duckPath.slice(0, 20)}`)
  }

  // SVG path data contains no double-quotes, so `"[^"]*"` matches cleanly.
  const src = await readFile(faviconTsPath, "utf8")
  const next = src.replace(
    /const DUCK_PATH =\n {2}"[^"]*"/,
    `const DUCK_PATH =\n  "${duckPath}"`,
  )
  if (next === src && !src.includes(`"${duckPath}"`)) {
    throw new Error("could not locate the DUCK_PATH constant in favicon.ts")
  }
  await writeFile(faviconTsPath, next)

  console.log(
    `Wrote public/favicon.png (${FAVICON_SIZE}px) and DUCK_PATH (${duckPath.length} chars) into src/lib/favicon.ts`,
  )
}

main().catch((err) => {
  console.error(err)
  process.exit(1)
})
