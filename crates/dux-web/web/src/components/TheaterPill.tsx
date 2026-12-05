import { GripVertical } from "lucide-react"
import type * as React from "react"
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react"
import { flushSync } from "react-dom"

import { EllipsisMenuTrigger } from "@/components/EllipsisMenuTrigger"
import { AppMenuBody } from "@/components/AppMenu"
import { InputMenuItems } from "@/components/InputMenuItems"
import { PaneActionCluster } from "@/components/PaneActionCluster"
import { PaneMenu, type PaneMenuSubject } from "@/components/PaneMenu"
import { PaneInputGroup } from "@/components/PaneInputGroup"
import { SimpleTooltip } from "@/components/SimpleTooltip"
import { Button } from "@/components/ui/button"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuSeparator,
} from "@/components/ui/dropdown-menu"
import { useIsCoarsePointer } from "@/hooks/use-coarse-pointer"
import { usePrefersReducedMotion } from "@/hooks/use-reduced-motion"
import { useTheaterPillFocus } from "@/hooks/use-theater"
import { FLAP_FILLET_BOX, filletShape } from "@/lib/flapShape"
import {
  FLIGHT_ATTACH_MS,
  FLIGHT_CARRY_MS,
  FLIGHT_EASE,
  FLIGHT_SHAPE_MS,
  FLIGHT_TAB_RADIUS_PX,
  FLIGHT_TRAVEL_MS,
  FLAP_FILL_VAR,
  carryCanJoin,
  flightEaseProgress,
  flightOffset,
  flightTranslation,
  flightTurnedInAir,
  peekFlapFill,
  peekFlapRect,
  transparentShadow,
  type FlightPhase,
} from "@/lib/theaterFlight"
import { notifyInfo } from "@/lib/notify"
import type { SelectedTarget } from "@/lib/store"
import {
  classifyPillGesture,
  clampPillPosition,
  markPillHintShown,
  nudgePillPosition,
  readPillHintPending,
  readPillPosition,
  resolvePillPosition,
  THEATER_PILL_GRIP_SLOT_PX,
  writePillPosition,
  type PillPosition,
  type PillSize,
} from "@/lib/theaterPill"
import type { SessionView } from "@/lib/types"
import { cn } from "@/lib/utils"

import {
  settleParts,
  startParts,
  turnParts,
  type FlightParts,
} from "./theaterFlightParts"
import { theaterPillBox } from "./theaterPillBox"

// Floating action cluster for theater mode; rendered inside the pane's overlay
// box (`TerminalStack`) so input rows cannot shift it over tap targets.
export function TheaterPill({
  target,
  session,
  flight = null,
}: {
  target: SelectedTarget
  /// The focused pane's owning session, when it has one. A terminal pane passes
  /// `undefined`, which is what drops the changed-file count.
  session: SessionView | undefined
  /// The flight stage, or `null` on a surface with no docked flap to leave from
  /// or land on, where the cluster simply appears.
  flight?: FlightPhase | null
}) {
  const boxRef = useRef<HTMLDivElement | null>(null)
  // Focus lands on the cluster's theater toggle: the press that raised this pill
  // destroyed the control the user was on.
  const exitRef = useRef<HTMLButtonElement | null>(null)
  useTheaterPillFocus(exitRef)
  const coarse = useIsCoarsePointer()
  const reducedMotion = usePrefersReducedMotion()
  const drag = usePillDrag(boxRef)
  usePillHint()
  const sessionId = session?.id
  // The PTY behind the pane this pill is painted over, keyed the way the shells
  // key the pane, so the input group read is that pane's and not the last registered.
  const paneId = target.kind === "agent" ? target.tabId : target.terminalId
  const paneSubject: PaneMenuSubject | null = session
    ? { kind: "agent", session }
    : target.kind === "terminal"
      ? { kind: "terminal", terminalId: target.terminalId, owner: target.owner }
      : null
  // The fillets belong to the flight, not to a form factor, and are hidden
  // outside its stages, so this decides DOM weight only.
  const flies = flight !== null
  const gripless = useFlightChoreography(
    boxRef,
    flight,
    drag.position,
    drag.restMovedRef,
    drag.carryRef,
  )
  const box = theaterPillBox({
    flight,
    position: drag.position,
    dragging: drag.dragging,
    snapOnce: drag.snapOnce,
    reducedMotion,
    gripless,
  })

  return (
    <div
      ref={boxRef}
      data-testid="theater-pill"
      className={box.className}
      style={box.style}
    >
      {flies ? <FlapFillets /> : null}
      <SimpleTooltip content={coarse ? "" : "Drag to move"}>
        <Button
          variant="ghost"
          size="icon"
          data-testid="theater-pill-grip"
          // Native button for keyboard focus and arrow-key nudging (no ARIA role
          // exists for a 2D move handle); click/Enter/Space are intentionally inert.
          aria-label="Drag handle: drag, or use the arrow keys, to move the pill"
          // `touch-none` stops page scroll/long-press during drag. 18px width (h-10 kept)
          // is flanked by the pill edge and theater toggle; taps on the grip are inert.
          className={cn(
            "dux-pill-grip h-10 w-[18px] shrink-0 cursor-grab touch-none rounded-full px-0 text-muted-foreground select-none active:cursor-grabbing",
            // Inert paint: it indicates a grab, it does not offer a press. The
            // grip's own tooltip stamps data-popup-open, which the shared button
            // base would otherwise repaint as a pressed fill.
            "hover:bg-transparent hover:text-muted-foreground dark:hover:bg-transparent",
            "data-[popup-open]:bg-transparent data-[popup-open]:text-muted-foreground",
            "active:not-aria-[haspopup]:translate-y-0",
          )}
          onPointerDown={drag.onPointerDown}
          onPointerMove={drag.onPointerMove}
          onPointerUp={drag.onPointerUp}
          onPointerCancel={drag.onPointerCancel}
          onLostPointerCapture={drag.onLostPointerCapture}
          onKeyDown={drag.onKeyDown}
        >
          <GripVertical />
        </Button>
      </SimpleTooltip>

      {/* Shares `PaneActionCluster` with the docked flap so the phone's detach
        * handoff overlays them identically before translating. */}
      <PaneActionCluster
        target={target}
        sessionId={sessionId}
        theaterRef={exitRef}
        ellipsis={
          paneSubject ? (
            <PaneMenu
              subject={paneSubject}
              pane={target}
              side="top"
              // Theater unmounts the cog chrome, so app actions drill out of this menu.
              settingsDrill
            />
          ) : (
            <TheaterAppMenu paneId={paneId} />
          )
        }
      />
    </div>
  )
}

// Concave flap fillets worn during flight; hidden via CSS outside flight stages
// and animated by `theaterFlightParts.ts` inside them.
function FlapFillets() {
  const left = filletShape("left")
  const right = filletShape("right")
  const box = FLAP_FILLET_BOX
  return (
    <>
      {[
        { side: "l", shape: left },
        { side: "r", shape: right },
      ].map(({ side, shape }) => (
        <svg
          key={side}
          aria-hidden
          className={`dux-pill-fillet dux-pill-fillet-${side}`}
          // Faded out unless a flight animation is driving it: what makes a
          // tab shape that nothing is fading or growing impossible to paint.
          style={{ opacity: 0 }}
          width={box}
          height={box}
          viewBox={`0 0 ${box} ${box}`}
        >
          {/* Inherits the band colour published by the flap (plain background or strip tone). */}
          <path d={shape.fill} fill={`var(${FLAP_FILL_VAR}, var(--dux-flap-bg))`} />
          <path
            d={shape.stroke}
            fill="none"
            stroke="var(--border)"
            strokeWidth={1}
          />
        </svg>
      ))}
    </>
  )
}

// Runs imperative flight transitions in the pill's own layout effect after its
// coordinates flush; returns whether the grip slot is currently collapsed.
function useFlightChoreography(
  boxRef: React.RefObject<HTMLDivElement | null>,
  flight: FlightPhase | null,
  position: PillPosition | null,
  restMovedRef: React.RefObject<((shift: ScreenShift) => void) | null>,
  carryRef: React.RefObject<CarryControl | null>,
): boolean {
  // Keyed on the stage it was written for, so a new stage's default takes over
  // by itself rather than needing a reset pass that would cost a render.
  const [override, setOverride] = useState<{
    phase: FlightPhase
    gripless: boolean
  } | null>(null)
  // Which stage has already had its routine run. Never reset: it only ever
  // holds the stage that ran, so any other stage fails the guard on its own.
  const ranRef = useRef<FlightPhase | null>(null)
  const partsRef = useRef<FlightParts>(new Map())
  // Last committed inline left/top; mid-air turns rebase the painted transform
  // against these when a re-clamp moves the pill's coordinates between stages.
  const paintedAtRef = useRef<{ left: number; top: number } | null>(null)
  // When the running travel started, for a re-clamp that has to know how far
  // along it is where the browser's own clock for it cannot be read.
  const travelStartRef = useRef(0)
  // When the last carry lands, on `performance.now()`'s clock, or `null` when
  // none is running. A late carry outlives the stage that wrote it.
  const carryLandsRef = useRef<number | null>(null)
  const carryTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  // Clears the inline transition once the carry animation finishes (preferring
  // Web Animations over a timer, which fires a frame early and snaps the end).
  const releaseWhenLanded = useCallback((box: HTMLElement) => {
    const kept = box.style.transition
    const lands = carryLandsRef.current
    if (carryTimerRef.current !== null) clearTimeout(carryTimerRef.current)
    carryTimerRef.current = null
    const release = () => {
      if (box.style.transition === kept) box.style.transition = ""
      if (carryLandsRef.current === lands) carryLandsRef.current = null
    }
    const running = carryAnimation(box)
    if (!running) {
      const left = Math.max(0, (lands ?? 0) - performance.now())
      carryTimerRef.current = setTimeout(() => {
        carryTimerRef.current = null
        release()
      }, left)
      return
    }
    const follow = (anim: Animation) => {
      // Style updates can replace an unstarted transition; follow a cancel to its
      // replacement before releasing.
      anim.finished.then(release, () => {
        const next = carryAnimation(box)
        if (next && next !== anim) follow(next)
        else release()
      })
    }
    follow(running)
  }, [])
  const setStageGripless = useCallback(
    (phase: FlightPhase, gripless: boolean) =>
      setOverride({ phase, gripless }),
    [],
  )

  useLayoutEffect(() => {
    const box = boxRef.current
    if (!box || flight === null) return
    if (ranRef.current === flight) return

    if (flight === "detaching" || flight === "returning") {
      if (!position) return
      const from = peekFlapRect()
      if (!from) return
      const previous = ranRef.current
      ranRef.current = flight
      const start: FlightStart = flightTurnedInAir(previous, flight)
        ? "air"
        : flight === "detaching" && previous === "attaching"
          ? "snap"
          : "dock"
      travelStartRef.current = performance.now()
      // A new travel replaces inline transitions; any active carry folds into its start.
      carryLandsRef.current = null
      const was = paintedAtRef.current
      const carry =
        start === "air" && was
          ? { x: was.left - position.x, y: was.top - position.y }
          : { x: 0, y: 0 }
      if (flight === "detaching") {
        runDetach(box, from, start, carry, (on) =>
          setStageGripless("detaching", on),
        )
      } else {
        runReturn(box, from, position, start, carry, (on) =>
          setStageGripless("returning", on),
        )
      }
      if (start === "dock") startParts(box, partsRef.current, flight)
      else turnParts(box, partsRef.current, flight, start === "air")
      return
    }

    if (flight === "attaching") {
      const dock = peekFlapRect()
      if (!dock) return
      ranRef.current = flight
      carryLandsRef.current = null
      runAttach(box, dock)
      startParts(box, partsRef.current, "attaching")
      return
    }

    ranRef.current = flight
    const lands = carryLandsRef.current
    const carrying =
      lands !== null &&
      lands > performance.now() &&
      box.style.transition.includes("translate ")
    // Preserve the exact transition string while a carry is running: dropping or
    // rewriting it in Chrome cancels or restarts the carry's easing curve.
    clearFlightStyles(box, position, carrying ? box.style.transition : null)
    settleParts(partsRef.current)
    if (carrying) releaseWhenLanded(box)
    else carryLandsRef.current = null
  }, [boxRef, flight, position, setStageGripless, releaseWhenLanded])

  useEffect(
    () => () => {
      if (carryTimerRef.current !== null) clearTimeout(carryTimerRef.current)
    },
    [],
  )

  // Wires re-clamp carry and drag handoff callbacks; invoked synchronously
  // before coordinate commits so carry and move paint in the same frame.
  useLayoutEffect(() => {
    restMovedRef.current = (shift) => {
      const box = boxRef.current
      if (!box) return
      const lands = carryLandsRef.current
      const carrying =
        ranRef.current === "floating" &&
        lands !== null &&
        lands > performance.now()
      if (ranRef.current === "detaching" || carrying) {
        const landed = carryReclamp(box, shift, travelStartRef.current)
        if (landed === null) return
        carryLandsRef.current = landed
        // Past the departure, nothing else will hand the list back.
        if (carrying) releaseWhenLanded(box)
      }
    }
    carryRef.current = {
      settle: () => {
        const box = boxRef.current
        const lands = carryLandsRef.current
        // Only a carry that has outlived the departure: during a travel the
        // flight owns the transition list, and a press does not take it over.
        if (
          !box ||
          lands === null ||
          lands <= performance.now() ||
          (ranRef.current !== "floating" && ranRef.current !== "expanding")
        ) {
          return null
        }
        const painted = translateOf(getComputedStyle(box).translate)
        if (carryTimerRef.current !== null) clearTimeout(carryTimerRef.current)
        carryTimerRef.current = null
        carryLandsRef.current = null
        box.style.transition = ""
        box.style.translate = ""
        return painted
      },
      resume: (held) => {
        const box = boxRef.current
        if (!box) return
        const landed = carryReclamp(
          box,
          { x: -held.x, y: -held.y },
          travelStartRef.current,
        )
        if (landed === null) return
        carryLandsRef.current = landed
        releaseWhenLanded(box)
      },
    }
    return () => {
      restMovedRef.current = null
      carryRef.current = null
    }
  }, [boxRef, restMovedRef, carryRef, releaseWhenLanded])

  useLayoutEffect(() => {
    const box = boxRef.current
    const left = Number.parseFloat(box?.style.left ?? "")
    const top = Number.parseFloat(box?.style.top ?? "")
    paintedAtRef.current =
      Number.isFinite(left) && Number.isFinite(top) ? { left, top } : null
  })

  // Detach and attach start gripless to match the flap; travels flip the slot
  // via `override` after measuring the collapsed width.
  if (override && flight !== null && override.phase === flight) {
    return override.gripless
  }
  return flight === "detaching" || flight === "attaching"
}

// Travel origin: `dock` (settled flap), `snap` (mid-attach at the band),
// or `air` (reversed mid-flight from current painted position and shape).
type FlightStart = "dock" | "snap" | "air"

// Mid-transition styles read before mutating `style.transition`: changing it
// cancels running transitions and makes `getComputedStyle` report end values.
interface PaintedFlight {
  transform: string
  /// What a re-clamp's carry still adds on top of the transform, as computed.
  translate: string
  borderRadius: string
  borderTopColor: string
  boxShadow: string
}

function readPainted(box: HTMLElement): PaintedFlight {
  const cs = getComputedStyle(box)
  return {
    transform: cs.transform,
    translate: cs.translate,
    borderRadius: cs.borderRadius,
    borderTopColor: cs.borderTopColor,
    boxShadow: cs.boxShadow,
  }
}

/// Hold the shape the frame on screen has, so the next transition eases on
/// from it. The caller has already switched transitions off.
function holdPaintedShape(box: HTMLElement, painted: PaintedFlight): void {
  box.style.borderRadius = painted.borderRadius
  box.style.borderTopColor = painted.borderTopColor
  box.style.boxShadow = painted.boxShadow
}

/// The transform the frame on screen has, as an inline value, for a box whose
/// coordinates moved by `-carry` since that frame was painted.
function paintedTransform(
  painted: PaintedFlight,
  carry: { x: number; y: number },
): string {
  const own = painted.transform === "none" ? "" : painted.transform
  const carried = translateOf(painted.translate)
  const x = carry.x + carried.x
  const y = carry.y + carried.y
  if (x === 0 && y === 0) return own
  return `translate(${x}px, ${y}px) ${own}`.trim()
}

function translateOf(value: string | undefined): { x: number; y: number } {
  if (!value || value === "none") return { x: 0, y: 0 }
  const [x = 0, y = 0] = value
    .trim()
    .split(/\s+/)
    .map((v) => Number.parseFloat(v) || 0)
  return { x, y }
}

// Compensates a mid-flight corner `shift` via CSS `translate` (leaving the
// travel's `transform` intact); returns landing time (`performance.now()`) or null.
function carryReclamp(
  box: HTMLElement,
  shift: ScreenShift,
  startedAt: number,
): number | null {
  if (shift.x === 0 && shift.y === 0) return null
  const now = performance.now()
  const painted = translateOf(getComputedStyle(box).translate)
  const offset = { x: painted.x - shift.x, y: painted.y - shift.y }
  // Joining a transition at `elapsed` via negative delay requires scaling the
  // start offset by `1 / remainingProgress` so the painted jump equals `offset`.
  const travelAt = travelElapsed(box) ?? now - startedAt
  const ownAt = ownCarryElapsed(box)
  const [duration, elapsed] = carryCanJoin(FLIGHT_TRAVEL_MS - travelAt)
    ? [FLIGHT_TRAVEL_MS, travelAt]
    : ownAt !== null && carryCanJoin(FLIGHT_CARRY_MS - ownAt)
      ? [FLIGHT_CARRY_MS, ownAt]
      : [FLIGHT_CARRY_MS, 0]
  const scale = 1 / (1 - flightEaseProgress(elapsed / duration))
  // Keep the travel's transition entries verbatim so they don't restart; slice
  // before `translate ` (always last) because cubic-bezier() contains commas.
  const written = box.style.transition
  const cut = written.indexOf("translate ")
  const travel = (cut < 0 ? written : written.slice(0, cut))
    .trim()
    .replace(/,$/, "")
  const listed = travel === "" ? [] : [travel]
  box.style.transition = [...listed, "translate 0s"].join(", ")
  box.style.translate = `${offset.x * scale}px ${offset.y * scale}px`
  void box.offsetWidth
  box.style.transition = [
    ...listed,
    elapsed > 0
      ? `translate ${duration}ms ${FLIGHT_EASE} ${-elapsed}ms`
      : `translate ${duration}ms ${FLIGHT_EASE}`,
  ].join(", ")
  box.style.translate = ""
  return now + duration - elapsed
}

// Duration (`FLIGHT_CARRY_MS` vs travel) distinguishes a standalone late carry.
function ownCarryElapsed(box: HTMLElement): number | null {
  const anim = carryAnimation(box)
  const timing = anim?.effect?.getTiming()
  if (!anim || anim.currentTime === null || timing?.duration !== FLIGHT_CARRY_MS) {
    return null
  }
  return Number(anim.currentTime) - Number(timing.delay ?? 0)
}

function carryAnimation(box: HTMLElement): Animation | null {
  if (typeof box.getAnimations !== "function") return null
  for (const anim of box.getAnimations()) {
    if (
      "transitionProperty" in anim &&
      anim.transitionProperty === "translate" &&
      anim.playState !== "finished"
    ) {
      return anim
    }
  }
  return null
}

function travelElapsed(box: HTMLElement): number | null {
  if (typeof box.getAnimations !== "function") return null
  for (const anim of box.getAnimations()) {
    if (
      "transitionProperty" in anim &&
      anim.transitionProperty === "transform" &&
      anim.currentTime !== null
    ) {
      return Number(anim.currentTime)
    }
  }
  return null
}

// Clears flight inline styles; leaves `left`/`top` intact when `position` is
// set because React skips re-applying unchanged inline props on the next diff.
function clearFlightStyles(
  box: HTMLElement,
  position: PillPosition | null,
  keptTransition: string | null = null,
): void {
  const style = box.style
  style.transition = keptTransition ?? ""
  style.transform = ""
  style.translate = ""
  style.transformOrigin = ""
  style.borderRadius = ""
  style.boxShadow = ""
  style.borderTopColor = ""
  style.willChange = ""
  style.right = ""
  style.bottom = ""
  // Keep the band fill on the settled pill: the flap unmounts while floating,
  // and clearing this property would fall back to the strip's tone.
  style.setProperty(FLAP_FILL_VAR, peekFlapFill())
  if (position) return
  style.left = ""
  style.top = ""
}

// Exact half-height radius rather than `999px`: CSS transitions toward a
// clamped radius spend most of the duration above the clamp and look snapped.
function capsuleRadiusPx(box: HTMLElement): string {
  return `${box.offsetHeight / 2}px`
}

// Sets `left`/`top` and clears `right`/`bottom` to `auto` so the fallback
// corner classes do not stretch the absolutely positioned box across both axes.
function pinTopLeft(
  box: HTMLElement,
  here: { left: number; top: number },
): void {
  box.style.left = `${here.left}px`
  box.style.top = `${here.top}px`
  box.style.right = "auto"
  box.style.bottom = "auto"
}

function parentPoint(box: HTMLElement): { left: number; top: number } {
  const parent = box.parentElement?.getBoundingClientRect()
  return { left: parent?.left ?? 0, top: parent?.top ?? 0 }
}

function surfaceOffset(box: HTMLElement, rect: DOMRect): {
  left: number
  top: number
} {
  return flightOffset(rect, parentPoint(box))
}

function runDetach(
  box: HTMLElement,
  from: DOMRect,
  start: FlightStart,
  carry: { x: number; y: number },
  setGripless: (on: boolean) => void,
): void {
  const painted = readPainted(box)
  const shadow = transparentShadow(painted.boxShadow)

  box.style.transition = "none"
  box.style.willChange = "transform"
  box.style.transformOrigin = "top left"
  // Active carry folds into the starting `transform` below.
  box.style.translate = ""
  if (start === "air") {
    box.style.transform = paintedTransform(painted, carry)
  } else {
    // A box still carrying a transform measures where that puts it, not where
    // it rests, so it is taken off before the rest is read.
    box.style.transform = ""
    const move = flightTranslation(from, box.getBoundingClientRect())
    box.style.transform = `translate(${move.x}px, ${move.y}px)`
  }
  box.style.setProperty(FLAP_FILL_VAR, peekFlapFill())
  if (start === "dock") {
    box.style.borderRadius = `0 0 ${FLIGHT_TAB_RADIUS_PX}px ${FLIGHT_TAB_RADIUS_PX}px`
    box.style.borderTopColor = "transparent"
    if (shadow) box.style.boxShadow = shadow
  } else {
    holdPaintedShape(box, painted)
  }
  // Force the browser to take all of that before the end values land, or the
  // two writes coalesce into one and there is nothing to animate.
  void box.offsetWidth

  box.style.transition = [
    `transform ${FLIGHT_TRAVEL_MS}ms ${FLIGHT_EASE}`,
    `border-radius ${FLIGHT_SHAPE_MS}ms ${FLIGHT_EASE}`,
    `border-top-color ${FLIGHT_SHAPE_MS}ms ease`,
    `box-shadow ${FLIGHT_TRAVEL_MS}ms ease`,
  ].join(", ")
  box.style.transform = ""
  box.style.borderTopColor = ""
  box.style.boxShadow = ""
  box.style.borderRadius = capsuleRadiusPx(box)
  setGripless(false)
}

// Travels home as a capsule (shape morph waits for `runAttach`); uses `position`
// state because React stops writing inline coordinates on the handoff commit.
function runReturn(
  box: HTMLElement,
  dock: DOMRect,
  position: PillPosition,
  start: FlightStart,
  carry: { x: number; y: number },
  setGripless: (on: boolean) => void,
): void {
  const painted = readPainted(box)
  const shadow = transparentShadow(painted.boxShadow)
  const here = { left: position.x, top: position.y }
  const parent = parentPoint(box)
  const from = {
    left: parent.left + here.left,
    top: parent.top + here.top,
  }
  const move = flightTranslation(dock, from)

  box.style.transition = "none"
  box.style.willChange = "transform"
  box.style.translate = ""
  // Pinned left and top for the flight: the grip collapse shrinks the box, and a
  // right-anchored one would slide its left edge out from under the translation.
  pinTopLeft(box, here)
  box.style.transformOrigin = "top left"
  // Returning chrome shifts the dock and the pill's surface equally, so this
  // surface-relative transform still lands on the dock.
  const air = start === "air"
  if (air) {
    box.style.transform = paintedTransform(painted, carry)
    holdPaintedShape(box, painted)
  }
  const capsule = capsuleRadiusPx(box)
  if (!air) box.style.borderRadius = capsule
  void box.offsetWidth

  box.style.transition = [
    `transform ${FLIGHT_TRAVEL_MS}ms ${FLIGHT_EASE}`,
    `box-shadow ${FLIGHT_TRAVEL_MS}ms ease`,
    ...(air
      ? [
          `border-radius ${FLIGHT_SHAPE_MS}ms ${FLIGHT_EASE}`,
          `border-top-color ${FLIGHT_SHAPE_MS}ms ease`,
        ]
      : []),
  ].join(", ")
  if (air) {
    box.style.borderRadius = capsule
    box.style.borderTopColor = ""
  }
  // The capsule must land shadowless: the flap has none, so a swap with one
  // still painted wipes a dark smear in a single frame.
  if (shadow) box.style.boxShadow = shadow
  box.style.transform = `translate(${move.x}px, ${move.y}px)`
  setGripless(true)
}

function runAttach(box: HTMLElement, dock: DOMRect): void {
  const here = surfaceOffset(box, dock)
  box.style.transition = "none"
  box.style.setProperty(FLAP_FILL_VAR, peekFlapFill())
  pinTopLeft(box, here)
  box.style.transform = ""
  // Drop the compositor layer before the reflow so icons re-snap to the device
  // pixel grid and do not nudge when the in-flow flap swaps in.
  box.style.willChange = "auto"
  void box.offsetWidth

  box.style.transition = [
    `border-radius ${FLIGHT_ATTACH_MS}ms ${FLIGHT_EASE}`,
    `border-top-color ${FLIGHT_ATTACH_MS}ms ease`,
  ].join(", ")
  box.style.borderRadius = `0 0 ${FLIGHT_TAB_RADIUS_PX}px ${FLIGHT_TAB_RADIUS_PX}px`
  // The flap is flush with the band, so it has no top edge to draw.
  box.style.borderTopColor = "transparent"
}

// Fallback `⋯` menu if a pane is neither agent nor terminal; exposes app
// actions, input controls, and theater exit since theater unmounts other menus.
function TheaterAppMenu({ paneId }: { paneId: string }) {
  return (
    <DropdownMenu>
      <SimpleTooltip content="Settings">
        <EllipsisMenuTrigger placement="floating" aria-label="Settings" />
      </SimpleTooltip>
      {/* Anchored above the trigger: the pill lives in the pane's bottom corner,
        * where a downward popup has nowhere to go. A phone renders a sheet. */}
      <DropdownMenuContent side="top" align="end">
        <PaneInputGroup ptyIds={[paneId]} />
        <AppMenuBody />
        <DropdownMenuSeparator />
        <InputMenuItems theaterExit />
      </DropdownMenuContent>
    </DropdownMenu>
  )
}

// One-time non-sticky toast (persisted in localStorage) teaching the drag grip.
function usePillHint(): void {
  useEffect(() => {
    if (!readPillHintPending()) return
    // Marked before the raise, so a double-invoked effect cannot toast twice.
    markPillHintShown()
    notifyInfo("Drag the pill's grip to move it anywhere in the terminal.")
  }, [])
}

// Remaining width the grip slot has yet to open (measured from layout, since
// the gripless class comes off before the transition runs); 1px DPR tolerance.
function gripSlotShortfall(box: HTMLElement): { px: number; settled: boolean } {
  const grip = box.querySelector<HTMLElement>('[data-testid="theater-pill-grip"]')
  const next = grip?.nextElementSibling
  if (!grip || !next) return { px: 0, settled: true }
  const occupied =
    next.getBoundingClientRect().left - grip.getBoundingClientRect().left
  const px = THEATER_PILL_GRIP_SLOT_PX - occupied
  const tolerance = devicePixel()
  return {
    px,
    settled:
      Math.abs(px) <= tolerance ||
      Math.abs(px - THEATER_PILL_GRIP_SLOT_PX) <= tolerance,
  }
}

function devicePixel(): number {
  const ratio = typeof window === "undefined" ? 1 : window.devicePixelRatio
  return ratio > 0 ? 1 / ratio : 1
}

/// How far something moved on screen, in CSS pixels.
interface ScreenShift {
  x: number
  y: number
}

/// A running carry, as a drag takes it over. A carry left running under a
/// drag would move the pill away from the finger for the rest of its ease.
interface CarryControl {
  // Stops a running carry, releases inline transitions, and returns the offset
  // it had painted (or null if none was running).
  settle: () => ScreenShift | null
  /// Ease a held offset down again from where it is painted, for a press that
  /// turned out to be a tap and moves nothing.
  resume: (held: ScreenShift) => void
}

interface PillDrag {
  position: PillPosition | null
  // Set by the flight; called before coordinate commits when the resting corner
  // shifts on screen from a re-clamp or surface move.
  restMovedRef: React.RefObject<((shift: ScreenShift) => void) | null>
  /// How a press takes over a carry still running. The flight sets it.
  carryRef: React.RefObject<CarryControl | null>
  /// Whether a drag is live, which suppresses the settle animation.
  dragging: boolean
  // Suppresses settle easing for one commit (on drop, or when a re-clamp keeps
  // the pill stationary on screen while the surface moves underneath).
  snapOnce: boolean
  onPointerDown: (ev: React.PointerEvent<HTMLElement>) => void
  onPointerMove: (ev: React.PointerEvent<HTMLElement>) => void
  onPointerUp: (ev: React.PointerEvent<HTMLElement>) => void
  onPointerCancel: (ev: React.PointerEvent<HTMLElement>) => void
  onLostPointerCapture: (ev: React.PointerEvent<HTMLElement>) => void
  onKeyDown: (ev: React.KeyboardEvent<HTMLElement>) => void
}

interface DragGesture {
  pointerId: number
  pointerType: string
  startX: number
  startY: number
  /// Where the pill is painted at the press, which the drag moves from.
  base: PillPosition
  /// Where its coordinates are, which the drag's transform is written off.
  origin: PillPosition
  /// What a carry the press took over had painted, `origin` to `base`.
  held: ScreenShift
  last: PillPosition
  lifted: boolean
  frame: number | null
}

// Manages pill placement, dragging, arrow nudging, and resize clamping; live
// drags mutate `transform` directly to avoid per-frame re-renders over xterm.
function usePillDrag(boxRef: React.RefObject<HTMLDivElement | null>): PillDrag {
  const [position, setPosition] = useState<PillPosition | null>(null)
  const [dragging, setDragging] = useState(false)
  const [snapOnce, setSnapOnce] = useState(false)
  const posRef = useRef<PillPosition | null>(null)
  // Unclamped user-chosen position (null = unplaced); re-clamps always derive
  // from this so temporary surface shrinks do not permanently shove the pill.
  const intentRef = useRef<PillPosition | null>(null)
  // The device's memory is read once, at the first measurement; after that the
  // intent above is the live answer and storage is write-only.
  const restoredRef = useRef(false)
  const sizesRef = useRef<{ surface: PillSize; pill: PillSize }>({
    surface: { width: 0, height: 0 },
    pill: { width: 0, height: 0 },
  })
  const gestureRef = useRef<DragGesture | null>(null)
  // Last resting corner in viewport coordinates so a re-clamp that offsets a
  // surface shift by the same amount registers zero on-screen movement.
  const restOnScreenRef = useRef<ScreenShift | null>(null)
  const restMovedRef = useRef<((shift: ScreenShift) => void) | null>(null)
  const carryRef = useRef<CarryControl | null>(null)
  const settledWidthRef = useRef<number | null>(null)

  const place = useCallback((next: PillPosition, persist: boolean) => {
    // A move the user made is meant to be seen, so it is never carried.
    restOnScreenRef.current = null
    posRef.current = next
    intentRef.current = next
    setPosition(next)
    if (persist) writePillPosition(next)
  }, [])

  // Measures pill and surface to re-clamp; `sync` uses `flushSync` inside
  // ResizeObserver so coordinates commit before the imminent browser paint.
  const measure = useCallback((sync = false) => {
    const box = boxRef.current
    const surfaceEl = box?.parentElement
    if (!box || !surfaceEl) return
    const s = surfaceEl.getBoundingClientRect()
    const p = box.getBoundingClientRect()
    const shortfall = gripSlotShortfall(box)
    const settling = p.width + shortfall.px
    const known = settledWidthRef.current
    // Clamp against the settled width (including unopened grip slot), snapping
    // mid-transition sub-pixel noise back to the last settled width within 1 DPR px.
    let width = settling
    if (shortfall.settled) {
      settledWidthRef.current = settling
    } else if (known !== null && Math.abs(settling - known) <= devicePixel()) {
      width = known
    }
    const sizes = {
      surface: { width: s.width, height: s.height },
      pill: { width, height: p.height },
    }
    sizesRef.current = sizes
    if (!restoredRef.current) {
      restoredRef.current = true
      intentRef.current = readPillPosition()
    }
    const next = resolvePillPosition(
      intentRef.current,
      sizes.surface,
      sizes.pill,
    )
    if (!next) return
    const onScreen = { x: s.left + next.x, y: s.top + next.y }
    const was = restOnScreenRef.current
    restOnScreenRef.current = onScreen
    if (was && (onScreen.x !== was.x || onScreen.y !== was.y)) {
      restMovedRef.current?.({ x: onScreen.x - was.x, y: onScreen.y - was.y })
    }
    const stayedOnScreen =
      was !== null &&
      Math.abs(onScreen.x - was.x) < 0.5 &&
      Math.abs(onScreen.y - was.y) < 0.5
    const current = posRef.current
    if (current && current.x === next.x && current.y === next.y) return
    posRef.current = next
    const commit = () => {
      if (stayedOnScreen) setSnapOnce(true)
      setPosition(next)
    }
    if (sync) flushSync(commit)
    else commit()
  }, [boxRef])


  const endGesture = useCallback(
    (commit: boolean) => {
      const g = gestureRef.current
      if (!g) return
      gestureRef.current = null
      if (g.frame !== null) cancelAnimationFrame(g.frame)
      const box = boxRef.current
      if (box) box.style.transform = ""
      setDragging(false)
      // An unlifted press was an inert tap; resume any carry it paused.
      if (!g.lifted && (g.held.x !== 0 || g.held.y !== 0)) {
        carryRef.current?.resume(g.held)
      }
      if (!commit || !g.lifted) return
      // Suppress settle easing for the drop commit so swapping the drag transform
      // for real coordinates does not animate back from the old corner.
      setSnapOnce(true)
      place(g.last, true)
    },
    [boxRef, place],
  )

  useLayoutEffect(() => {
    measure()
    if (typeof ResizeObserver === "undefined") return
    const box = boxRef.current
    const surfaceEl = box?.parentElement
    const ro = new ResizeObserver((entries) => {
      // End a live drag only on surface resize (re-clamping under an active transform
      // would double-move the pill); the pill's own width changes during flight.
      if (surfaceEl && entries.some((e) => e.target === surfaceEl)) {
        endGesture(true)
      }
      measure(true)
    })
    if (surfaceEl) ro.observe(surfaceEl)
    if (box) ro.observe(box)
    return () => ro.disconnect()
  }, [boxRef, measure, endGesture])

  // One painted frame: long enough for snapped coordinates to land without
  // easing, short enough that the next nudge or re-clamp still settles.
  useEffect(() => {
    if (!snapOnce) return
    const frame = requestAnimationFrame(() => setSnapOnce(false))
    return () => cancelAnimationFrame(frame)
  }, [snapOnce])

  const lift = useCallback(() => {
    const g = gestureRef.current
    if (!g || g.lifted) return
    g.lifted = true
    setDragging(true)
  }, [])

  const paint = useCallback(() => {
    const g = gestureRef.current
    if (!g || g.frame !== null) return
    g.frame = requestAnimationFrame(() => {
      const live = gestureRef.current
      if (!live) return
      live.frame = null
      const box = boxRef.current
      if (!box) return
      box.style.transform = `translate3d(${live.last.x - live.origin.x}px, ${
        live.last.y - live.origin.y
      }px, 0)`
    })
  }, [boxRef])

  const onPointerDown = useCallback(
    (ev: React.PointerEvent<HTMLElement>) => {
      if (!ev.isPrimary) return
      ev.stopPropagation()
      // A pane that has never been measured has no coordinates to drag from.
      measure()
      const origin = posRef.current
      if (!origin) return
      // Stop any running carry and hold its painted offset so the drag starts there.
      const held = carryRef.current?.settle() ?? { x: 0, y: 0 }
      const base = { x: origin.x + held.x, y: origin.y + held.y }
      const box = boxRef.current
      if (box && (held.x !== 0 || held.y !== 0)) {
        box.style.transform = `translate3d(${held.x}px, ${held.y}px, 0)`
      }
      try {
        ev.currentTarget.setPointerCapture(ev.pointerId)
      } catch {
        // Some browsers refuse capture for a pointer that has already been
        // released. The gesture still works while the pointer is over the grip.
      }
      const gesture: DragGesture = {
        pointerId: ev.pointerId,
        pointerType: ev.pointerType,
        startX: ev.clientX,
        startY: ev.clientY,
        base,
        origin,
        held,
        last: base,
        lifted: false,
        frame: null,
      }
      gestureRef.current = gesture
    },
    [boxRef, measure],
  )

  const onPointerMove = useCallback(
    (ev: React.PointerEvent<HTMLElement>) => {
      const g = gestureRef.current
      if (!g || ev.pointerId !== g.pointerId) return
      ev.stopPropagation()
      const dx = ev.clientX - g.startX
      const dy = ev.clientY - g.startY
      if (!g.lifted) {
        const verdict = classifyPillGesture({
          pointerType: g.pointerType,
          travel: Math.hypot(dx, dy),
          ended: false,
        })
        if (verdict !== "lift") return
        lift()
      }
      const { surface, pill } = sizesRef.current
      g.last = clampPillPosition(
        { x: g.base.x + dx, y: g.base.y + dy },
        surface,
        pill,
      )
      paint()
    },
    [lift, paint],
  )

  const onPointerUp = useCallback(
    (ev: React.PointerEvent<HTMLElement>) => {
      const g = gestureRef.current
      if (!g) return
      ev.stopPropagation()
      const verdict = g.lifted
        ? "lift"
        : classifyPillGesture({
            pointerType: g.pointerType,
            travel: Math.hypot(ev.clientX - g.startX, ev.clientY - g.startY),
            ended: true,
          })
      endGesture(verdict !== "tap")
    },
    [endGesture],
  )

  const onPointerCancel = useCallback(
    (ev: React.PointerEvent<HTMLElement>) => {
      if (!gestureRef.current) return
      ev.stopPropagation()
      endGesture(false)
    },
    [endGesture],
  )

  // Browser-revoked capture sends no `pointerup`; commit where the user dragged
  // it (normal releases retire `gestureRef` in `onPointerUp` first).
  const onLostPointerCapture = useCallback(
    (ev: React.PointerEvent<HTMLElement>) => {
      const g = gestureRef.current
      if (!g || ev.pointerId !== g.pointerId) return
      endGesture(true)
    },
    [endGesture],
  )

  // A pill that goes away under the finger takes its gesture with it, committing
  // nothing: an unmount is not a drop.
  useEffect(() => () => endGesture(false), [endGesture])

  // A window that loses focus never delivers the release either, and the drag
  // would still be armed on return, with the pill stuck under a transform.
  useEffect(() => {
    const onBlur = () => endGesture(true)
    window.addEventListener("blur", onBlur)
    return () => window.removeEventListener("blur", onBlur)
  }, [endGesture])

  const onKeyDown = useCallback(
    (ev: React.KeyboardEvent<HTMLElement>) => {
      const current = posRef.current
      if (!current) return
      const { surface, pill } = sizesRef.current
      if (!nudgePillPosition(current, ev.key, surface, pill)) return
      ev.preventDefault()
      // Stop any running carry, pin inline coords at the painted spot without
      // transition, then step so settle eases from where the pill was visible.
      const held = carryRef.current?.settle() ?? { x: 0, y: 0 }
      const from = { x: current.x + held.x, y: current.y + held.y }
      const next = nudgePillPosition(from, ev.key, surface, pill)
      if (!next) return
      const box = boxRef.current
      if (box && (held.x !== 0 || held.y !== 0)) {
        box.style.transition = "none"
        box.style.left = `${from.x}px`
        box.style.top = `${from.y}px`
        void box.offsetWidth
        box.style.transition = ""
        // Write directly instead of relying on React: a step clamped back onto the
        // previous state produces no React DOM diff and would leave the pinned spot.
        box.style.left = `${next.x}px`
        box.style.top = `${next.y}px`
      }
      place(next, true)
    },
    [boxRef, place],
  )

  return {
    position,
    restMovedRef,
    carryRef,
    dragging,
    snapOnce,
    onPointerDown,
    onPointerMove,
    onPointerUp,
    onPointerCancel,
    onLostPointerCapture,
    onKeyDown,
  }
}
