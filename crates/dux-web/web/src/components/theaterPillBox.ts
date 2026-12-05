import type * as React from "react"

import { flightOwnsPosition, type FlightPhase } from "@/lib/theaterFlight"
import { PILL_GRIPLESS_CLASS, type PillPosition } from "@/lib/theaterPill"
import { cn } from "@/lib/utils"

export function theaterPillBox(ctx: {
  flight: FlightPhase | null
  position: PillPosition | null
  dragging: boolean
  snapOnce: boolean
  reducedMotion: boolean
  gripless: boolean
}): { className: string; style: React.CSSProperties | undefined } {
  const { flight, position } = ctx
  const flightPlaces = flight !== null && flightOwnsPosition(flight)
  // Snap during "expanding" so returning top chrome does not ease the pill
  // upward ahead of the gesture.
  const positionSnaps = flightPlaces || flight === "expanding"
  return {
    className: cn(
      "absolute z-30 flex items-center gap-0.5 rounded-full border p-1",
      // Opaque flap-fill surface (no blur) so docked and floating colours match.
      "dux-pill-surface shadow-lg",
      // Corner fallback until measured; flight parking resets right/bottom to auto.
      position === null && "right-3.5 bottom-3.5",
      !ctx.reducedMotion &&
        !ctx.dragging &&
        !ctx.snapOnce &&
        !positionSnaps &&
        "transition-[left,top] duration-150 ease-out",
      ctx.gripless && PILL_GRIPLESS_CLASS,
      flight === "detaching" && "dux-flight-out",
      flight === "returning" && "dux-flight-in",
      flight === "attaching" && "dux-flight-attach",
    ),
    style:
      flightPlaces || position === null
        ? undefined
        : { left: position.x, top: position.y },
  }
}
