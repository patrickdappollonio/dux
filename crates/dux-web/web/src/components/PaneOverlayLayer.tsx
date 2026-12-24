import type { ReactNode } from "react"

/** Where a part sits inside its stack's box, in pixels. */
export type PartBounds = { top: number; left: number; width: number; height: number }

/** The layer a pane's floating overlay, such as the theater pill, floats in
 * over the pane: the layer takes no presses and the overlay does. `bounds`
 * shrinks it to one part of a stack; absent, it covers the whole pane. */
export function PaneOverlayLayer({
  bounds = null,
  children,
}: {
  bounds?: PartBounds | null
  children: ReactNode
}) {
  return (
    // Clip-path admits 1px above the pane for the band hairline at the pill
    // handoff while clipping shadows along the other three edges.
    <div
      data-testid="pane-overlay-layer"
      className="pointer-events-none absolute inset-0 z-30 [clip-path:polygon(0_-1px,100%_-1px,100%_100%,0_100%)] *:pointer-events-auto"
      data-bounds={bounds ? "part" : "stack"}
      style={bounds ? { ...bounds, right: "auto", bottom: "auto" } : undefined}
    >
      {children}
    </div>
  )
}
