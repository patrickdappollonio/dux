import {
  Check,
  Copy,
  Diff,
  Keyboard,
  KeyboardOff,
  Maximize2,
  Minimize2,
  SquareTerminal,
} from "lucide-react"
import type * as React from "react"
import { useLayoutEffect, useRef, type ReactNode } from "react"

import { MacroPopover } from "@/components/MacroPopover"
import { SimpleTooltip } from "@/components/SimpleTooltip"
import { WorkingGlyph } from "@/components/WorkingGlyph"
import { Button } from "@/components/ui/button"
import { ATTENTION_LOOK, FAILED_LOOK } from "@/lib/agentRow"
import { changesSummary } from "@/lib/changesSummary"
import { closingTerminalsOf, dockClosingTerminals } from "@/lib/closing"
import { providerMarkForSession } from "@/lib/providerMark"
import { phoneSwitch, type PartCue, type PhoneView } from "@/lib/layoutModel"
import { useIsMobile } from "@/hooks/use-mobile"
import { useAgentRowWatch } from "@/lib/paneCover"
import { keysToggleLabel, usePaneInputGroup } from "@/lib/paneInputGroup"
import { usePaneSelectMode, type PaneSelectMode } from "@/lib/paneSelectMode"
import { usePrefersReducedMotion } from "@/hooks/use-reduced-motion"
import { armTheaterToggleFocus } from "@/hooks/use-theater"
import {
  mobileAccessoryBarVisible,
  openChangedFiles,
  setAccessoryBarVisibility,
  switchPhonePart,
  toggleTheater,
  useDux,
} from "@/lib/store"
import type { SelectedTarget } from "@/lib/store"
import { terminalsForOwner } from "@/lib/terminals"
import { cn } from "@/lib/utils"

import { swapTheaterGlyphs } from "./theaterFlightParts"

// Shared pane action cluster rendered in both the mobile docked flap and the
// floating theater pill so the detach transition flies them as one surface.

// Bare 40px circle (ghost, not outline): the flap and pill are each a single
// rounded surface, where bordered buttons would read as nested surfaces.
const CLUSTER_BUTTON = "size-10 shrink-0 rounded-full"

export function PaneActionCluster({
  target,
  sessionId,
  theaterRef,
  ellipsis,
}: {
  target: SelectedTarget
  // Agent behind this pane, or undefined for a non-agent terminal (omits changes count and part switch).
  sessionId: string | undefined
  // Ref to the theater toggle so the enclosing surface can restore focus after a mode switch.
  theaterRef?: React.RefObject<HTMLButtonElement | null>
  // Surface-provided `⋯` menu trigger, shared across docks during the detach transition.
  ellipsis: ReactNode
}) {
  const selectMode = usePaneSelectMode([
    target.kind === "agent" ? target.tabId : target.terminalId,
  ])
  const selecting = selectMode?.active ? selectMode : null
  // Every control keeps its slot, so the part switch and the menu stay mounted
  // across the mode and a menu that turned it on hands focus back to its trigger.
  return (
    <>
      {selecting ? null : <TheaterMorphButton buttonRef={theaterRef} />}
      {selecting ? null : <MacroPopover variant="pill" target={target} />}
      {selecting ? null : <ChangesCountButton sessionId={sessionId} />}
      {selecting ? null : <KeysToggleButton target={target} />}
      {selecting ? <SelectModeButtons mode={selecting} /> : null}
      <PartSwitchButton target={target} sessionId={sessionId} />
      {ellipsis}
    </>
  )
}

// The select-text mode's Copy and Done, in place of the cluster's other
// controls while it is on.
function SelectModeButtons({ mode }: { mode: PaneSelectMode }) {
  return (
    <>
      <SimpleTooltip content="Copy selected text">
        <Button
          variant="ghost"
          size="icon"
          data-testid="pane-select-copy"
          className={CLUSTER_BUTTON}
          aria-label="Copy selected text"
          // The press reads the selection, which a phone may clear before the click.
          // A click with no press of its own (a key, assistive technology) has
          // detail 0 and copies the selection as it stands.
          onPointerDown={mode.pressCopy}
          onClick={(event) => mode.copy(event.detail > 0)}
        >
          <Copy />
        </Button>
      </SimpleTooltip>
      <SimpleTooltip content="Done selecting text">
        <Button
          variant="ghost"
          size="icon"
          data-testid="pane-select-done"
          className={CLUSTER_BUTTON}
          aria-label="Done selecting text"
          onClick={mode.done}
        >
          <Check />
        </Button>
      </SimpleTooltip>
    </>
  )
}

// Keeps both icons mounted in one grid cell so toggling theater mode can
// cross-rotate them in place instead of swapping elements.
function TheaterMorphButton({
  buttonRef,
}: {
  buttonRef?: React.RefObject<HTMLButtonElement | null>
}) {
  const { theater } = useDux()
  const label = theater ? "Leave theater mode" : "Theater mode"
  const glyphsRef = useGlyphSwap(theater)
  return (
    <SimpleTooltip content={label}>
      <Button
        ref={buttonRef}
        variant="ghost"
        size="icon"
        data-testid="pane-theater-toggle"
        className={cn(CLUSTER_BUTTON, theater && "text-foreground")}
        aria-label={label}
        aria-pressed={theater}
        onClick={() => {
          // The press is about to destroy whichever surface it was made on, so
          // the surface that replaces it takes focus rather than the body.
          armTheaterToggleFocus()
          toggleTheater()
        }}
      >
        <span
          ref={glyphsRef}
          aria-hidden
          className="dux-icswap grid place-items-center"
        >
          <Maximize2 className="dux-ic-max" />
          <Minimize2 className="dux-ic-min" />
        </span>
      </Button>
    </SimpleTooltip>
  )
}

// Animates the icon swap in layout commit when `theater` flips on a mounted
// toggle; initial mount renders settled.
function useGlyphSwap(theater: boolean) {
  const ref = useRef<HTMLSpanElement | null>(null)
  const reducedMotion = usePrefersReducedMotion()
  const shown = useRef(theater)
  const swaps = useRef<Animation[]>([])
  useLayoutEffect(() => {
    const flipped = shown.current !== theater
    shown.current = theater
    if (reducedMotion) {
      swaps.current.forEach((a) => a.cancel())
      swaps.current = []
      return
    }
    const root = ref.current
    if (!flipped || !root) return
    swaps.current = swapTheaterGlyphs(root, swaps.current, theater)
  }, [theater, reducedMotion])
  return ref
}

function ChangesCountButton({ sessionId }: { sessionId: string | undefined }) {
  const { changes } = useDux()
  const summary = changesSummary(changes, sessionId)
  if (!summary) return null
  return (
    <SimpleTooltip content="Changed files">
      <Button
        variant="ghost"
        size="icon"
        data-testid="pane-changes-count"
        className="h-10 w-auto shrink-0 gap-1.5 rounded-full px-3"
        aria-label={summary.countLabel}
        onClick={() => openChangedFiles()}
      >
        <Diff />
        <span className="text-sm">{summary.count}</span>
      </Button>
    </SimpleTooltip>
  )
}

// Phone-only toggle; desktop surfaces expose this control in PaneInputGroup.
function KeysToggleButton({ target }: { target: SelectedTarget }) {
  const isMobile = useIsMobile()
  const duxState = useDux()
  const group = usePaneInputGroup([
    target.kind === "agent" ? target.tabId : target.terminalId,
  ])
  if (!isMobile || !group?.keysToggle) return null
  const visible = mobileAccessoryBarVisible(duxState)
  const label = keysToggleLabel(visible)
  return (
    <SimpleTooltip content={label}>
      <Button
        variant="ghost"
        size="icon"
        data-testid="pane-keys-toggle"
        className={CLUSTER_BUTTON}
        aria-label={label}
        onClick={() => void setAccessoryBarVisibility(!visible)}
      >
        {visible ? <KeyboardOff /> : <Keyboard />}
      </Button>
    </SimpleTooltip>
  )
}

const PART_CUE_LOOK: Record<PartCue, string | undefined> = {
  attention: ATTENTION_LOOK,
  failed: FAILED_LOOK,
  working: "text-dux-working",
  plain: undefined,
}

const PART_CUE_WORDS: Record<PartCue, string> = {
  attention: ", needs you",
  failed: ", failed",
  working: ", working",
  plain: "",
}

// Phone-only switcher between an agent and its terminals; hidden while
// watched so nothing under the take-over card advertises terminals.
function PartSwitchButton({
  target,
  sessionId,
}: {
  target: SelectedTarget
  sessionId: string | undefined
}) {
  const isMobile = useIsMobile()
  const { spine, bootstrap, pendingSlotTab } = useDux()
  const watching = useAgentRowWatch(sessionId).watched
  const session = spine?.sessions.find((s) => s.id === sessionId)
  if (!isMobile || watching || session === undefined) return null
  const terminals = terminalsForOwner(spine?.terminals ?? [], {
    kind: "session",
    sessionId: session.id,
  })
  const closing = dockClosingTerminals(closingTerminalsOf(spine), session.id)
  const view: PhoneView = target.kind === "terminal" ? "terminals" : "agent"
  const shown = phoneSwitch(view, session, terminals, closing.length)
  if (shown === null) return null
  const toTerminals = shown.shows === "terminals"
  const label = `${toTerminals ? `Show terminals (${shown.count})` : "Show the agent"}${PART_CUE_WORDS[shown.cue]}`
  const source = toTerminals
    ? { icon: SquareTerminal }
    : {
        mark: providerMarkForSession(
          bootstrap?.provider_drop_paste,
          session,
          pendingSlotTab,
        ),
      }
  return (
    <SimpleTooltip content={label}>
      <Button
        variant="ghost"
        size="icon"
        data-testid="pane-part-switch"
        data-cue={shown.cue}
        className={
          toTerminals ? "h-10 w-auto shrink-0 gap-1.5 rounded-full px-3" : CLUSTER_BUTTON
        }
        aria-label={label}
        onClick={() => switchPhonePart(session.id)}
      >
        {/* No bounce in the static cluster; shared cueKey keeps flap and pill
            pulses in phase across the detach transition. */}
        <WorkingGlyph
          {...source}
          working={shown.cue === "working"}
          look={PART_CUE_LOOK[shown.cue]}
          bounce={false}
          cueKey={`part-switch:${session.id}`}
        />
        {toTerminals ? <span className="text-sm">{shown.count}</span> : null}
      </Button>
    </SimpleTooltip>
  )
}
