// Pure geometry for `ImageZoomViewer`: scale modes, canvas layout, and pointer-anchored scroll.
// Viewport and canvas values are CSS pixels; image coordinates are natural image pixels.

export interface Size {
  width: number
  height: number
}

export interface Point {
  x: number
  y: number
}

/** Fit draws the whole picture (never above 100%), width fills the pane's
 * width, free is a scale the user chose. */
export type ZoomMode = "fit" | "width" | "free"

export const MIN_ZOOM = 0.1
export const MAX_ZOOM = 8
/** Padding in CSS pixels around the image inside the scroll canvas. */
export const CANVAS_PAD = 16

const ZOOM_STOPS = [
  0.1, 0.25, 0.33, 0.5, 0.67, 0.75, 0.9, 1, 1.25, 1.5, 2, 3, 4, 6, 8,
]

export function clampZoom(scale: number): number {
  if (!Number.isFinite(scale)) return 1
  return Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, scale))
}

// Lower than MIN_ZOOM so fit mode can show very long images whole without hitting zero scale.
const FIT_FLOOR = 0.01

function clampFit(scale: number): number {
  return Math.min(MAX_ZOOM, Math.max(FIT_FLOOR, scale))
}

function available(viewport: number): number {
  return Math.max(1, viewport - 2 * CANVAS_PAD)
}

export function fitScale(natural: Size, viewport: Size): number {
  if (natural.width <= 0 || natural.height <= 0) return 1
  return clampFit(
    Math.min(
      1,
      available(viewport.width) / natural.width,
      available(viewport.height) / natural.height,
    ),
  )
}

/** Fills viewport width, intentionally enlarging images narrower than the pane. */
export function fitWidthScale(natural: Size, viewport: Size): number {
  if (natural.width <= 0) return 1
  return clampFit(available(viewport.width) / natural.width)
}

export function resolveScale(
  mode: ZoomMode,
  freeScale: number,
  natural: Size,
  viewport: Size,
): number {
  switch (mode) {
    case "fit":
      return fitScale(natural, viewport)
    case "width":
      return fitWidthScale(natural, viewport)
    case "free":
      return clampZoom(freeScale)
  }
}

/** Steps to the adjacent zoom stop above (1) or below (-1) without skipping stops. */
export function stepZoom(scale: number, direction: 1 | -1): number {
  const eps = 1e-6
  if (direction > 0) {
    return ZOOM_STOPS.find((s) => s > scale + eps) ?? MAX_ZOOM
  }
  for (let i = ZOOM_STOPS.length - 1; i >= 0; i--) {
    if (ZOOM_STOPS[i] < scale - eps) return ZOOM_STOPS[i]
  }
  return MIN_ZOOM
}

/** Scale multiplier for one Ctrl/Cmd+wheel event; exponential mapping keeps trackpad pinches
 * and coarse mouse wheel notches proportional after normalizing line/page deltaMode. */
export function wheelZoomFactor(deltaY: number, deltaMode: number): number {
  const pixels = deltaMode === 1 ? deltaY * 16 : deltaMode === 2 ? deltaY * 400 : deltaY
  // Cap a single event so a coarse wheel notch jumps by at most ~2x.
  const capped = Math.max(-350, Math.min(350, pixels))
  return Math.exp(-capped * 0.002)
}

export interface CanvasLayout {
  canvas: Size
  left: number
  top: number
  width: number
  height: number
  scale: number
}

export function canvasLayout(
  natural: Size,
  scale: number,
  viewport: Size,
): CanvasLayout {
  const width = natural.width * scale
  const height = natural.height * scale
  const canvas = {
    width: Math.max(viewport.width, width + 2 * CANVAS_PAD),
    height: Math.max(viewport.height, height + 2 * CANVAS_PAD),
  }
  return {
    canvas,
    left: (canvas.width - width) / 2,
    top: (canvas.height - height) / 2,
    width,
    height,
    scale,
  }
}

export function canPan(layout: CanvasLayout, viewport: Size): boolean {
  return (
    layout.canvas.width > viewport.width + 0.5 ||
    layout.canvas.height > viewport.height + 0.5
  )
}

/** Natural image pixel at `canvasPoint`; intentionally unclamped so margin points still anchor. */
export function imagePointAt(layout: CanvasLayout, canvasPoint: Point): Point {
  return {
    x: (canvasPoint.x - layout.left) / layout.scale,
    y: (canvasPoint.y - layout.top) / layout.scale,
  }
}

export function clampScroll(layout: CanvasLayout, viewport: Size, scroll: Point): Point {
  const maxX = Math.max(0, layout.canvas.width - viewport.width)
  const maxY = Math.max(0, layout.canvas.height - viewport.height)
  return {
    x: Math.min(maxX, Math.max(0, scroll.x)),
    y: Math.min(maxY, Math.max(0, scroll.y)),
  }
}

/** Clamped scroll offset placing `imagePoint` under `viewportPoint` (viewport top-left origin). */
export function anchoredScroll(
  layout: CanvasLayout,
  viewport: Size,
  imagePoint: Point,
  viewportPoint: Point,
): Point {
  return clampScroll(layout, viewport, {
    x: layout.left + imagePoint.x * layout.scale - viewportPoint.x,
    y: layout.top + imagePoint.y * layout.scale - viewportPoint.y,
  })
}

export function zoomPercent(scale: number): string {
  return `${Math.round(scale * 100)}%`
}

/** Parses explicit px width/height or viewBox from an SVG root, or null if neither is valid.
 * Avoids the browser's synthetic 150px height for viewBox-only SVGs. */
export function svgIntrinsicSize(text: string): Size | null {
  if (typeof DOMParser === "undefined") return null
  const root = new DOMParser().parseFromString(text, "image/svg+xml").documentElement
  if (root.nodeName.toLowerCase() !== "svg") return null
  const length = (name: string) => {
    const raw = root.getAttribute(name)?.trim() ?? ""
    // Only plain or px lengths: a percentage or em says nothing on its own.
    const m = /^(\d+(?:\.\d+)?)(px)?$/.exec(raw)
    return m ? Number(m[1]) : 0
  }
  const width = length("width")
  const height = length("height")
  if (width > 0 && height > 0) return { width, height }
  const box = (root.getAttribute("viewBox") ?? "")
    .trim()
    .split(/[\s,]+/)
    .map(Number)
  if (box.length === 4 && box[2] > 0 && box[3] > 0) {
    return { width: box[2], height: box[3] }
  }
  return null
}
