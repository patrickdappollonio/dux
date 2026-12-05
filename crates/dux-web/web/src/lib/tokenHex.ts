/** Resolves a CSS color token (including oklch) to 6-digit uppercase sRGB hex
 * without `#` via a 1x1 canvas, returning `fallback` when canvas/CSS is unavailable. */
export function tokenHex(property: string, fallback: string): string {
  if (typeof document === "undefined") return fallback
  const value = getComputedStyle(document.documentElement)
    .getPropertyValue(property)
    .trim()
  if (value === "") return fallback
  let ctx: CanvasRenderingContext2D | null
  try {
    const canvas = document.createElement("canvas")
    canvas.width = 1
    canvas.height = 1
    ctx = canvas.getContext("2d", { willReadFrequently: true })
  } catch {
    return fallback
  }
  if (!ctx) return fallback
  // A value the canvas cannot parse is ignored, leaving the fallback to paint.
  ctx.fillStyle = `#${fallback}`
  ctx.fillStyle = value
  ctx.fillRect(0, 0, 1, 1)
  const [r, g, b] = ctx.getImageData(0, 0, 1, 1).data
  return [r, g, b]
    .map((c) => c.toString(16).padStart(2, "0"))
    .join("")
    .toUpperCase()
}
