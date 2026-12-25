import { Check, Copy, PanelRightOpen } from "lucide-react"
import { useMemo, useRef, useState, type RefObject } from "react"

import { AppMenu } from "@/components/AppMenu"
import { MacroPopover } from "@/components/MacroPopover"
import { readStackMemory } from "@/lib/stackMemory"
import { PaneMenu } from "@/components/PaneMenu"
import { HeaderChipGlyph } from "@/components/headerChipGlyphs"
import {
  insetHeaderChips,
  insetHeaderPaneSubject,
  insetHeaderShownTab,
} from "@/components/insetHeaderView"
import { SimpleTooltip } from "@/components/SimpleTooltip"
import { NewTabButton, StackNewDialog } from "@/components/StackNewDialog"
import { TheaterToggle } from "@/components/TheaterToggle"
import { HEADER_BUTTON_ROW, HeaderButton } from "@/components/HeaderButton"
import { FoldHoldContext, useFoldToFit } from "@/hooks/use-fold-to-fit"
import { useMacrosBlockedHint } from "@/hooks/use-macros-blocked"
import { useTheaterToggleFocusWhen } from "@/hooks/use-theater"
import {
  addToAgentBlockHint,
  useAgentChangeBlock,
  useRowDriverLabel,
} from "@/hooks/use-agent-active-elsewhere"
import { useAgentRowWatch } from "@/lib/paneCover"
import { useIsCoarsePointer } from "@/hooks/use-coarse-pointer"
import { useIsNarrowComputerLayout } from "@/hooks/use-mobile"
import {
  headerChipSpokenText,
  headerChipTooltip,
  type HeaderChip,
} from "@/lib/headerSubject"
import { hasTouchPoints, usePaneSelectMode } from "@/lib/paneSelectMode"
import { providerMarkForShownTab, type ProviderMark } from "@/lib/providerMark"
import type { SessionView } from "@/lib/types"
import { changesSummary } from "@/lib/changesSummary"
import { formatRegularCount } from "@/lib/formatRegularCount"
import {
  changesPaneEffectivelyHidden,
  changesSpacerPercent,
  showChangesPane,
  toggleTheater,
  useDux,
  type SelectedTarget,
} from "@/lib/store"
import { cn } from "@/lib/utils"

// Desktop center-pane header: subject chips on the left, pane controls that
// fold into the pane menu when tight, and a right-edge spacer aligned to Changes.

function ChipTooltip({ chip }: { chip: HeaderChip }) {
  const { title, value, hint } = headerChipTooltip(chip)
  return (
    <div className="flex flex-col gap-0.5">
      <span className="font-medium">{title}</span>
      <span className="[overflow-wrap:anywhere]">{value}</span>
      {hint ? <span className="text-muted-foreground">{hint}</span> : null}
    </div>
  )
}

// Non-primary chips carry a much larger shrink factor so the primary chip yields
// last; clipping the container also hides a lone glyph once its text collapses.
function Chip({ chip, mark }: { chip: HeaderChip; mark?: ProviderMark | null }) {
  return (
    <SimpleTooltip content={<ChipTooltip chip={chip} />}>
      <span
        data-chip={chip.kind}
        role="group"
        aria-label={headerChipSpokenText(chip)}
        className={
          "flex min-w-0 items-center gap-1.5 overflow-hidden text-sm text-muted-foreground " +
          (chip.primary ? "shrink" : "shrink-[9999]")
        }
      >
        <HeaderChipGlyph kind={chip.kind} mark={mark} className="size-3.5 shrink-0" />
        <span
          data-fold-name
          className="min-w-0 truncate font-medium text-foreground"
        >
          {chip.value}
        </span>
      </span>
    </SimpleTooltip>
  )
}

// Header controls in the order they fold into the pane menu when tight.
const FOLD_ORDER = ["theater", "macros", "new-tab"] as const

export function InsetHeader() {
  const dux = useDux()
  const { spine, selectedSessionId, selectedTarget } = dux
  const session = spine?.sessions.find((s) => s.id === selectedSessionId)
  const shownTabId = session
    ? (dux.stackTabs[session.id] ?? readStackMemory(session.id).tab ?? undefined)
    : undefined
  const chips = insetHeaderChips(
    spine,
    session,
    selectedTarget,
    shownTabId,
    // Under the take-over card nothing says the agent has terminals.
    useAgentRowWatch(session?.id).watched,
  )

  const paneSubject = insetHeaderPaneSubject(spine, session, selectedTarget)
  const assistantMark = session
    ? providerMarkForShownTab(
        dux.bootstrap?.provider_drop_paste,
        session,
        insetHeaderShownTab(session, selectedTarget, shownTabId),
        dux.pendingSlotTab,
      )
    : null
  const newTabSession =
    paneSubject?.kind === "agent" ? paneSubject.session : null
  // Fold header controls into the pane menu when chips overflow, only while that menu exists.
  const paneMenuRef = useRef<HTMLButtonElement | null>(null)
  const hasNewTab = newTabSession !== null
  const foldItems = useMemo(
    () => FOLD_ORDER.filter((item) => item !== "new-tab" || hasNewTab),
    [hasNewTab],
  )
  const summary = changesSummary(dux.changes, session?.id)
  const reopenWords = summary ? formatRegularCount(summary.count, "file") : undefined
  const { isFolded, settled, rowRef, itemRef, hold } = useFoldToFit({
    enabled: Boolean(paneSubject && selectedTarget),
    items: foldItems,
    // Include the reopen label so width changes (e.g. "9 files" -> "10 files") re-measure.
    watch: [...chips.map((c) => c.value), reopenWords ?? ""].join("\u0000"),
    focusOnFold: paneMenuRef,
  })
  const folded = {
    newTab: newTabSession !== null && isFolded("new-tab"),
    theater: isFolded("theater"),
    macros: isFolded("macros"),
  }

  // Mirrors the Changes panel's percentage width so pane controls align with
  // the terminal pane's right edge without measuring pixels.
  const narrow = useIsNarrowComputerLayout()
  const spacer = changesSpacerPercent(dux, narrow)
  const paneHidden = changesPaneEffectivelyHidden(dux, narrow)

  // Includes the visible count so the accessible name contains the label and reads it once.
  const reopenName = reopenWords
    ? `Show Changes pane, ${reopenWords}`
    : "Show Changes pane"

  return (
    // Holds folding while a header popover, dialog, or pane menu is open.
    <FoldHoldContext.Provider value={hold}>
      <header className="relative flex h-12 shrink-0 items-center gap-2 border-b px-3">
        {/* Absolute to align with the full header box (the px offset accounts for
            the 1px panel handle below); omitted on narrow layouts where it crosses the cog. */}
        {!paneHidden && !narrow && (
          <span
            aria-hidden="true"
            data-testid="changes-divider-continuation"
            className="pointer-events-none absolute inset-y-0 w-px bg-border"
            style={{ right: `calc(${spacer}% - ${spacer / 100}px)` }}
          />
        )}
        <div
          ref={rowRef}
          className="flex min-w-0 flex-1 items-center gap-3.5 overflow-hidden"
        >
          {chips.map((chip) => (
            <Chip
              key={chip.kind}
              chip={chip}
              mark={chip.kind === "assistant" ? assistantMark : undefined}
            />
          ))}
        </div>

        {/* Direct header children so folding a control leaves no gap behind. */}
        {selectedTarget && newTabSession && !folded.newTab ? (
          <span ref={itemRef("new-tab")} className="flex shrink-0">
            <NewTabButton session={newTabSession} />
          </span>
        ) : null}
        {/* Rendered only alongside the pane menu so folded controls have a destination. */}
        {selectedTarget && paneSubject && !folded.theater ? (
          <span ref={itemRef("theater")} className="flex shrink-0">
            <TheaterToggle settled={settled} />
          </span>
        ) : null}
        {selectedTarget && paneSubject && !folded.macros ? (
          <span ref={itemRef("macros")} className="flex shrink-0">
            <MacroPopover target={selectedTarget} />
          </span>
        ) : null}
        {/* Deliberately excluded from folding: this is the only control that reopens a hidden Changes pane. */}
        {paneHidden && (
          <SimpleTooltip content={reopenName}>
            <HeaderButton
              icon={<PanelRightOpen />}
              label={reopenWords}
              aria-label={reopenName}
              onClick={() => showChangesPane()}
            />
          </SimpleTooltip>
        )}
        {paneSubject && selectedTarget ? <SelectModeButtons target={selectedTarget} /> : null}
        {paneSubject && selectedTarget ? (
          <HeaderPaneMenu
            subject={paneSubject}
            target={selectedTarget}
            newTabSession={newTabSession}
            folded={folded}
            triggerRef={paneMenuRef}
          />
        ) : null}

        {/* Right-aligns the app menu inside the Changes-width spacer so preceding
            controls align with the terminal pane edge and the menu stays intact at 0%. */}
        <div
          data-testid="changes-pane-spacer"
          className={cn(HEADER_BUTTON_ROW, "min-w-fit justify-end")}
          style={{ width: `${spacer}%` }}
        >
          <AppMenu />
        </div>
      </header>
    </FoldHoldContext.Provider>
  )
}

// The select-text mode's Copy and Done while it is on, beside the pane menu,
// as the phone's flap shows them. A device with touch selects with its own
// handles and Copy, and leaves from the menu, so it gets neither here.
function SelectModeButtons({ target }: { target: SelectedTarget }) {
  const mode = usePaneSelectMode([target.kind === "agent" ? target.tabId : target.terminalId])
  const touch = useIsCoarsePointer() || hasTouchPoints()
  if (touch || !mode?.active) return null
  return (
    <>
      <SimpleTooltip content="Copy selected text">
        <HeaderButton
          icon={<Copy />}
          label="Copy"
          aria-label="Copy selected text"
          // The press reads the selection before the click can change it; a
          // click with no press of its own (a key) has detail 0.
          onPointerDown={mode.pressCopy}
          onClick={(event) => mode.copy(event.detail > 0)}
        />
      </SimpleTooltip>
      <SimpleTooltip content="Done selecting text">
        <HeaderButton
          icon={<Check />}
          label="Done"
          aria-label="Done selecting text"
          onClick={mode.done}
        />
      </SimpleTooltip>
    </>
  )
}

// Desktop pane menu. Folded New-tab and macro actions wait for menu close
// before opening so the closing menu does not steal focus from them.
function HeaderPaneMenu({
  subject,
  target,
  newTabSession,
  folded,
  triggerRef,
}: {
  subject: NonNullable<ReturnType<typeof insetHeaderPaneSubject>>
  target: SelectedTarget
  newTabSession: SessionView | null
  folded: { newTab: boolean; theater: boolean; macros: boolean }
  triggerRef: RefObject<HTMLButtonElement | null>
}) {
  const { theater } = useDux()
  const newTabBlock = useAgentChangeBlock(newTabSession)
  const newTabDevice = useRowDriverLabel(
    newTabSession === null ? null : { sessionId: newTabSession.id },
  )
  const newTabBlocked =
    newTabBlock === null ? null : addToAgentBlockHint(newTabBlock, newTabDevice)
  const pendingRef = useRef<"new-tab" | "macros" | null>(null)
  const [adding, setAdding] = useState(false)
  const [macrosOpen, setMacrosOpen] = useState(false)
  const macrosBlocked = useMacrosBlockedHint(target)
  useTheaterToggleFocusWhen(triggerRef, !theater && folded.theater)
  return (
    <>
      <PaneMenu
        subject={subject}
        // Keyed to the focused pane target (e.g. a companion terminal's id) even
        // when `subject` is its owning agent.
        pane={target}
        appearance="header"
        // App-menu cog sits alongside this trigger in the same header.
        settingsDrill={false}
        triggerRef={triggerRef}
        folded={
          folded.newTab || folded.theater || folded.macros
            ? {
                newTab:
                  newTabSession && folded.newTab
                    ? () => (pendingRef.current = "new-tab")
                    : undefined,
                newTabBlocked,
                theater: folded.theater ? () => toggleTheater() : undefined,
                macros: folded.macros
                  ? () => (pendingRef.current = "macros")
                  : undefined,
                macrosBlocked,
              }
            : undefined
        }
        onCloseComplete={() => {
          const pending = pendingRef.current
          pendingRef.current = null
          if (pending === "new-tab") setAdding(true)
          if (pending === "macros") setMacrosOpen(true)
        }}
      />
      {newTabSession ? (
        <StackNewDialog
          session={newTabSession}
          open={adding}
          onClose={() => setAdding(false)}
        />
      ) : null}
      <MacroPopover
        target={target}
        anchored={{ ref: triggerRef, open: macrosOpen, onOpenChange: setMacrosOpen }}
      />
    </>
  )
}
