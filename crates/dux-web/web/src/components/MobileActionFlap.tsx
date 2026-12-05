import type * as React from "react"
import { useLayoutEffect, useRef, useState } from "react"
import { PanelTopClose, PanelTopOpen } from "lucide-react"

import { PaneActionCluster } from "@/components/PaneActionCluster"
import { PaneMenu, type PaneMenuSubject } from "@/components/PaneMenu"
import { SimpleTooltip } from "@/components/SimpleTooltip"
import { Button } from "@/components/ui/button"
import { useFlapHidden } from "@/hooks/use-flap-hidden"
import { usePrefersReducedMotion } from "@/hooks/use-reduced-motion"
import { useTheaterToggleFocusWhen } from "@/hooks/use-theater"
import { setFlapHidden } from "@/lib/flapHidden"
import { buildFlapShape, FLAP_BLEED } from "@/lib/flapShape"
import {
  FLAP_FILL_VAR,
  FLIGHT_ATTACH_MS,
  FLIGHT_EASE,
  registerFlapElement,
} from "@/lib/theaterFlight"
import { useDux, type SelectedTarget } from "@/lib/store"
import { cn } from "@/lib/utils"

// Docked phone action flap hanging from the top band while theater is off.
// Uses a measured SVG silhouette rather than CSS borders to avoid subpixel seams.
export function MobileActionFlap({
  target,
  subject,
  band,
  hidden = false,
  moving = false,
}: {
  // Active pane target for macros and input; may differ from subject for a companion terminal.
  target: SelectedTarget
  // Agent or terminal subject deciding the menu and whether a changed-file count renders.
  subject: PaneMenuSubject
  // Top band this flap hangs from ("strip" for tab strip tone, "plain" for app background).
  band: "strip" | "plain"
  // Mounted at opacity 0 during return flight so flight measurements match the real dock.
  hidden?: boolean
  // Marks the flap inert during theater transitions so late taps do not open its menu.
  moving?: boolean
}) {
  const ref = useRef<HTMLDivElement | null>(null)
  const theaterRef = useRef<HTMLButtonElement | null>(null)
  const shape = useFlapShape(ref)
  const folded = useFlapHidden()
  const reducedMotion = usePrefersReducedMotion()
  useTheaterToggleFocusWhen(theaterRef, !hidden && !folded)
  useLayoutEffect(() => registerFlapElement(ref.current), [])

  return (
    // Clips the folded flap at the band hairline (1px) plus SVG bleed.
    <div
      className="pointer-events-none absolute inset-x-0 bottom-0 overflow-hidden"
      style={{ top: -(1 + FLAP_BLEED) }}
    >
      <div
        ref={ref}
        data-testid="mobile-action-flap"
        data-toast-clear
        // z-30 sits above chrome (z-10) and full-pane covers (z-20) so controls remain reachable.
        // No drop shadow on purpose: soft shadows band into a visible box on the dark terminal.
        className={cn(
          "pointer-events-auto absolute right-3 z-30 flex items-center gap-0.5 p-[5px]",
        )}
        // Hidden uses opacity: 0 + inert instead of visibility: hidden because
        // child buttons' transition-all delays inherited visibility changes.
        inert={hidden || folded || moving}
        aria-hidden={folded || undefined}
        // TheaterPill reads this CSS var back via peekFlapFill() during flight.
        style={
          {
            [FLAP_FILL_VAR]:
              band === "strip" ? "var(--dux-flap-bg)" : "var(--background)",
            top: FLAP_BLEED,
            // Lifts the entire silhouette (including bleed and hairline) above the clip.
            transform: folded
              ? `translateY(calc(-100% - ${FLAP_BLEED + 2}px))`
              : undefined,
            transition: reducedMotion
              ? undefined
              : `transform ${FLIGHT_ATTACH_MS}ms ${FLIGHT_EASE}`,
            ...(hidden ? { opacity: 0 } : null),
          } as React.CSSProperties
        }
      >
        {shape ? (
          <svg
            aria-hidden
            className="pointer-events-none absolute -z-10"
            width={shape.width}
            height={shape.height}
            viewBox={shape.viewBox}
            style={{ left: shape.left, top: shape.top }}
          >
            <path d={shape.fill} fill={`var(${FLAP_FILL_VAR})`} />
            <path
              d={shape.stroke}
              fill="none"
              stroke="var(--border)"
              strokeWidth={1}
            />
          </svg>
        ) : null}

        <PaneActionCluster
          target={target}
          sessionId={subject.kind === "agent" ? subject.session.id : undefined}
          theaterRef={theaterRef}
          ellipsis={
            <PaneMenu
              subject={subject}
              pane={target}
              side="bottom"
              // Phone pane headers omit the Settings cog, so app actions drill out from here.
              settingsDrill
            />
          }
        />
      </div>
    </div>
  )
}

/**
 * Header toggle that folds or shows the phone action flap across panes.
 * Ghost variant because it toggles header chrome rather than acting on the session.
 */
export function FlapToggle({ still }: {
  // False while the header or theater flight is moving, marking the toggle inert.
  still: boolean
}) {
  const folded = useFlapHidden()
  const { theater } = useDux()
  const ref = useRef<HTMLButtonElement | null>(null)
  // Takes focus on theater exit when the flap is folded and its own toggle is inert.
  useTheaterToggleFocusWhen(ref, folded && !theater)
  const label = folded ? "Show actions" : "Hide actions"
  return (
    <SimpleTooltip content={label} side="bottom">
      <Button
        ref={ref}
        variant="ghost"
        size="icon"
        className="size-10 shrink-0"
        aria-label={label}
        inert={!still}
        onClick={() => setFlapHidden(!folded)}
      >
        {folded ? <PanelTopOpen /> : <PanelTopClose />}
      </Button>
    </SimpleTooltip>
  )
}

function useFlapShape(ref: React.RefObject<HTMLDivElement | null>) {
  const [box, setBox] = useState({ width: 0, height: 0 })
  useLayoutEffect(() => {
    const el = ref.current
    if (!el) return
    const read = () => {
      // Snap edges to device pixels to match the browser's painted CSS box;
      // fractional widths otherwise leave the SVG half a pixel off the landing pill.
      const r = el.getBoundingClientRect()
      const dpr = window.devicePixelRatio || 1
      const snap = (v: number) => Math.round(v * dpr) / dpr
      const width = snap(r.right) - snap(r.left)
      const height = snap(r.bottom) - snap(r.top)
      setBox((prev) =>
        prev.width === width && prev.height === height
          ? prev
          : { width, height },
      )
    }
    read()
    if (typeof ResizeObserver === "undefined") return
    const ro = new ResizeObserver(read)
    ro.observe(el)
    return () => ro.disconnect()
  }, [ref])
  return buildFlapShape(box)
}
