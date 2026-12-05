import * as React from "react"

import { useFlapHidden } from "@/hooks/use-flap-hidden"
import { usePrefersReducedMotion } from "@/hooks/use-reduced-motion"
import { flapHiddenChangedAt } from "@/lib/flapHidden"
import { useDux } from "@/lib/store"
import { theaterTransitionMs, topChromeHidden } from "@/lib/theater"
import {
  FLIGHT_ATTACH_MS,
  flightForModeFrom,
  flightHoldMs,
  flightNext,
  type FlightPhase,
} from "@/lib/theaterFlight"

/** Drives the phone theater flight phase machine; swaps without a flight on mount,
 *  when a full-pane cover changes chrome visibility, or while the flap is folded or sliding. */
export function useTheaterFlight(coverOwnsPane: boolean): FlightPhase {
  const { theater } = useDux()
  const hidden = topChromeHidden({ theater, coverOwnsPane })
  const reducedMotion = usePrefersReducedMotion()
  const flapFolded = useFlapHidden()
  const chromeMs = React.useRef(theaterTransitionMs(reducedMotion))
  React.useEffect(() => {
    chromeMs.current = theaterTransitionMs(reducedMotion)
  }, [reducedMotion])

  const [phase, setPhase] = React.useState<FlightPhase>(() =>
    hidden ? "floating" : "docked",
  )
  const wasTheater = React.useRef(theater)
  const wasHidden = React.useRef(hidden)

  React.useEffect(() => {
    if (wasHidden.current === hidden) {
      wasTheater.current = theater
      return
    }
    // The mode moving is the user's gesture and flies; the chrome moving while
    // the mode stands still is the cover, and that one swaps.
    const flapAtRest =
      !flapFolded && performance.now() - flapHiddenChangedAt() >= FLIGHT_ATTACH_MS
    const ms = wasTheater.current === theater || !flapAtRest ? 0 : chromeMs.current
    wasTheater.current = theater
    wasHidden.current = hidden
    setPhase((live) => flightForModeFrom(live, hidden, ms))
  }, [theater, hidden, flapFolded])

  const wasFolded = React.useRef(flapFolded)
  React.useEffect(() => {
    if (wasFolded.current === flapFolded) return
    wasFolded.current = flapFolded
    setPhase(hidden ? "floating" : "docked")
  }, [flapFolded, hidden])

  React.useEffect(() => {
    const hold = flightHoldMs(phase, chromeMs.current)
    if (hold === null) return
    const timer = setTimeout(
      () => setPhase((live) => (live === phase ? flightNext(live) : live)),
      hold,
    )
    return () => clearTimeout(timer)
  }, [phase])

  return phase
}
