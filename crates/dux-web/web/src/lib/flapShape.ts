// Inline SVG paths for the docked flap: CSS borders and gradient fillets seam at fractional DPRs.
// Fill bleeds into the band and traces the stroke's outer edge so translucent lines do not stack.

// Top concave fillet radius in px; smaller arcs quantize away at DPR 1.
export const FLAP_FILLET_R = 12

export const FLAP_BOTTOM_R = 10

export const FLAP_BLEED = 2

// Flat hairline overhang before each fillet (px), covering DPR rounding and the 0.5px side inset.
export const FLAP_OVERHANG = 3

/** SVG box and paths for one flap; `left`/`top` are negative offsets from the body's top-left corner. */
export interface FlapShape {
  width: number
  height: number
  viewBox: string
  left: number
  top: number
  fill: string
  stroke: string
}

/** Returns `null` until `body` has positive dimensions so no wrong-width frame is painted. */
export function buildFlapShape(
  body: { width: number; height: number },
): FlapShape | null {
  const w = body.width
  const h = body.height
  if (!(w > 0) || !(h > 0)) return null

  const f = FLAP_FILLET_R
  // Inset 1px strokes by 0.5px to match the pill's CSS border box and land on whole pixels at DPR 1.
  // Centerline radius keeps the outer corner at the full bottom radius.
  const r = FLAP_BOTTOM_R - 0.5
  const o = FLAP_OVERHANG

  const width = w + 2 * (f + o)
  const height = h + FLAP_BLEED + 1
  const xl = o + f + 0.5
  const xr = o + f + w - 0.5
  const y0 = FLAP_BLEED + 0.5
  const yb = FLAP_BLEED + h - 0.5
  // Outer stroke edge coordinates traced by the fill path.
  const yh = y0 + 0.5
  const xlo = xl - 0.5
  const xro = xr + 0.5
  const ybo = yb + 0.5
  const ro = r + 0.5
  const fo = f - 0.5

  const stroke =
    `M 0 ${y0} L ${xl - f} ${y0}` +
    ` A ${f} ${f} 0 0 1 ${xl} ${y0 + f}` +
    ` L ${xl} ${yb - r}` +
    ` A ${r} ${r} 0 0 0 ${xl + r} ${yb}` +
    ` L ${xr - r} ${yb}` +
    ` A ${r} ${r} 0 0 0 ${xr} ${yb - r}` +
    ` L ${xr} ${y0 + f}` +
    ` A ${f} ${f} 0 0 1 ${xr + f} ${y0}` +
    ` L ${width} ${y0}`

  return {
    width,
    height,
    viewBox: `0 0 ${width} ${height}`,
    left: -(f + o),
    top: -FLAP_BLEED,
    fill:
      `M 0 0 L 0 ${yh} L ${xl - f} ${yh}` +
      ` A ${fo} ${fo} 0 0 1 ${xlo} ${y0 + f}` +
      ` L ${xlo} ${ybo - ro}` +
      ` A ${ro} ${ro} 0 0 0 ${xlo + ro} ${ybo}` +
      ` L ${xro - ro} ${ybo}` +
      ` A ${ro} ${ro} 0 0 0 ${xro} ${ybo - ro}` +
      ` L ${xro} ${y0 + f}` +
      ` A ${fo} ${fo} 0 0 1 ${xr + f} ${yh}` +
      ` L ${width} ${yh} L ${width} 0 Z`,
    stroke,
  }
}

/** Standalone fillet SVG size (px): radius plus 0.5px stroke inset on each end. */
export const FLAP_FILLET_BOX = FLAP_FILLET_R + 1

export interface FilletShape {
  fill: string
  stroke: string
}

export function filletShape(side: "left" | "right"): FilletShape {
  const f = FLAP_FILLET_R
  // Arcs land on the pill's 1px border center (0.5px inset) to match the docked flap.
  // Fill traces the arc's inner edge and extends into the pill box under the band color.
  const b = FLAP_FILLET_BOX
  const fo = f - 0.5
  if (side === "left") {
    const stroke = `M 0.5 0.5 A ${f} ${f} 0 0 1 ${f + 0.5} ${f + 0.5}`
    const fill = `M 0.5 1 A ${fo} ${fo} 0 0 1 ${f} ${f + 0.5} L ${b} ${f + 0.5} L ${b} 0 L 0.5 0 Z`
    return { stroke, fill }
  }
  const stroke = `M ${f + 0.5} 0.5 A ${f} ${f} 0 0 0 0.5 ${f + 0.5}`
  const fill = `M ${f + 0.5} 1 A ${fo} ${fo} 0 0 0 1 ${f + 0.5} L 0 ${f + 0.5} L 0 0 L ${f + 0.5} 0 Z`
  return { stroke, fill }
}
