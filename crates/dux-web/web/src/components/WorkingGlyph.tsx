import type { LucideIcon } from "lucide-react"
import { type RefObject, useCallback, useLayoutEffect, useRef, useState } from "react"

import { ProviderIcon } from "@/components/ProviderIcon"
import {
  carryCueClock,
  forgetCueClock,
  holdCueClock,
  useWorkingCue,
  WORKING_PULSE_NAME,
  WORKING_BOUNCE_ANIMATION,
  WORKING_PULSE_ANIMATION,
} from "@/hooks/use-working-cue"
import type { ProviderMark } from "@/lib/providerMark"
import { cn } from "@/lib/utils"

// How a held look arrives once the glyph has landed: the color eases in, and
// any animation the look carries (the attention blink) starts only after it,
// so the landing reads as one movement rather than a step. The delay is
// important because the look's `animate-*` class sets the `animation`
// shorthand, which would otherwise reset it to zero.
const LANDED_LOOK_EASE =
  "transition-colors duration-200 ease-out [animation-delay:200ms]! motion-reduce:transition-none"

// The glyph's source: a Lucide-style icon for a terminal or a part switch, or a
// provider's own mark (or the robot) for a row that names a provider.
type WorkingGlyphSource =
  | { icon: LucideIcon; mark?: undefined }
  | { mark: ProviderMark | null; icon?: undefined }

/**
 * The one working glyph: the icon pulses while `working`, and a frame around
 * it bounces four times per pulse and finishes its bounce at rest on every
 * stop (pinned by the tests titled `USER-LOCKED: working glyph bounces with the
 * pulse and settles at rest`). The bounce rides the frame and the pulse the
 * icon, so the pulse can yield at once to a higher state without restarting or
 * jumping the bounce; `useWorkingCue` holds the reasoning. Under reduced motion
 * nothing bounces or eases.
 *
 * `working` must already be resolved through the surface's state ladder: it is
 * on exactly when the state word reads busy, so typing and needs-you turn it
 * off. Only the glyph waits; the word beside it changes at once.
 * `look` is the glyph's color and state animation for whatever the ladder says
 * now (the attention blink, the rail's typing tint). A new look waits while the
 * glyph is still landing from a stop, its bounce finishing and its opacity
 * easing back to full, and then eases in, so the glyph never changes color in
 * mid-air and the attention blink never multiplies the ease. Any other change
 * of look applies at once. `className` styles the icon, `frameClassName`
 * places the frame, which is the element that sits in the surrounding layout,
 * and `frameRef` hands the frame to `useWorkingPulseAnchor` so a state word
 * can pulse in step with it.
 *
 * The glyph is either a Lucide-style `icon` or, for a row that names a
 * provider, a `mark` (or `null` for the robot): `ProviderIcon` draws the one
 * the provider stands for, and it takes the same box, colour and animation as
 * the icon it replaces.
 */
export function WorkingGlyph({
  icon: Icon,
  mark: markProp,
  working,
  look,
  className,
  frameClassName,
  frameRef,
  bounce = true,
  cueKey,
}: WorkingGlyphSource & {
  working: boolean
  look?: string
  className?: string
  frameClassName?: string
  frameRef?: RefObject<HTMLSpanElement | null>
  /** False for a glyph that reports a part rather than names it, which pulses
   * and lands but never bounces. */
  bounce?: boolean
  /** Names the cue this glyph shows, so another instance of it mounted
   * elsewhere carries on from the same frame (see `carryCueClock`). */
  cueKey?: string
}) {
  const mark = markProp ?? null
  const { bouncing, pulsing, landing, attachBounce, attachPulse, handlers } =
    useWorkingCue<HTMLSpanElement, SVGSVGElement>(working, { bounce })
  const [frame, setFrame] = useState<HTMLSpanElement | null>(null)
  const [icon, setIcon] = useState<SVGSVGElement | null>(null)
  const attachFrame = useCallback(
    (el: HTMLSpanElement | null) => {
      attachBounce(el)
      setFrame(el)
      if (frameRef) frameRef.current = el
    },
    [attachBounce, frameRef],
  )
  const attachIcon = useCallback(
    (el: SVGSVGElement | null) => {
      attachPulse(el)
      setIcon(el)
    },
    [attachPulse],
  )

  const [shown, setShown] = useState(look)
  const [held, setHeld] = useState(false)
  const [eased, setEased] = useState(false)
  // A state update made during render lands on the NEXT render, so this render
  // computes the values it is about to store.
  let shownNow = shown
  let easedNow = eased
  if (look === shown) {
    if (held) setHeld(false)
  } else if (landing) {
    if (!held) setHeld(true)
  } else {
    shownNow = look
    easedNow = held
    setShown(look)
    setEased(held)
    setHeld(false)
  }

  // Held before the effects below read it, so an instance mounted in the same
  // commit as the one it replaces still finds that one's clock.
  useLayoutEffect(() => (cueKey === undefined ? undefined : holdCueClock(cueKey)), [cueKey])
  // A cue running when the glyph mounts carries on from its other instance's
  // clock; one that starts under a mounted glyph (seen at rest since it
  // mounted) is a new one and starts at once, as the list's.
  const pulseFresh = useRef(false)
  useLayoutEffect(() => {
    if (cueKey === undefined) return
    if (!pulsing) {
      if (!pulseFresh.current) forgetCueClock(cueKey, WORKING_PULSE_NAME)
      pulseFresh.current = true
      return
    }
    if (icon === null) return
    carryCueClock(icon, cueKey, !pulseFresh.current)
    pulseFresh.current = false
  }, [cueKey, pulsing, icon])
  const lookMounted = useRef(false)
  useLayoutEffect(() => {
    if (cueKey === undefined || frame === null) return
    // A look that changes under a mounted glyph is a new episode of it.
    if (lookMounted.current) forgetCueClock(cueKey)
    carryCueClock(frame, cueKey, !lookMounted.current)
    lookMounted.current = true
  }, [cueKey, shownNow, easedNow, frame])

  return (
    <span
      ref={attachFrame}
      {...handlers}
      data-slot="working-glyph"
      className={cn(
        "inline-flex shrink-0",
        bouncing && WORKING_BOUNCE_ANIMATION,
        shownNow,
        easedNow && !bouncing && LANDED_LOOK_EASE,
        frameClassName,
      )}
    >
      {Icon !== undefined ? (
        <Icon
          ref={attachIcon}
          className={cn("shrink-0", className, pulsing && WORKING_PULSE_ANIMATION)}
        />
      ) : (
        <ProviderIcon
          ref={attachIcon}
          mark={mark}
          className={cn("shrink-0", className, pulsing && WORKING_PULSE_ANIMATION)}
        />
      )}
    </span>
  )
}
