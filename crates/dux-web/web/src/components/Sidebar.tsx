import { Plus, SquareTerminal } from "lucide-react"
import type * as React from "react"
import { useCallback, useEffect, useRef, useState } from "react"

import { agentRowVisual, ATTENTION_LOOK, FAILED_LOOK } from "@/lib/agentRow"

import { ClosingGlyph } from "@/components/ClosingGlyph"
import { LauncherCorner } from "@/components/LauncherCorner"
import { AgentVitalsTooltip } from "@/components/AgentVitalsTooltip"
import { ConnDot } from "@/components/ConnDot"
import { FlatAgentList } from "@/components/FlatAgentList"
import { SimpleTooltip } from "@/components/SimpleTooltip"
import { ActionButton } from "@/components/ui/action-button"
import {
  Sidebar,
  SidebarContent,
  SidebarFooter,
  SidebarGroup,
  SidebarGroupContent,
  SidebarHeader,
  SidebarMenu,
  SidebarMenuButton,
  SidebarMenuItem,
  SidebarTrigger,
  isSidebarShortcut,
} from "@/components/ui/sidebar"
import { useSidebar } from "@/components/ui/sidebar"
import { changesCountFor } from "@/lib/agentVitals"
import { resolveInstanceTitle } from "@/lib/instanceTitle"
import { partitionProjects } from "@/lib/projects"
import { orderFlatRows, overlaidListInputs } from "@/lib/flatList"
import { closingListRows, closingTerminalsOf, withClosingRows } from "@/lib/closing"
import {
  assembleFlatTerminals,
  CLOSING_WORD,
  foldTerminalRows,
  type FlatTerminal,
} from "@/lib/flatTerminals"
import { terminalForeground, terminalTitle } from "@/lib/terminals"
import { workspaceProjectId } from "@/lib/agentWorkspace"
import {
  DIVIDER_CHROME,
  DIVIDER_DRAG_THRESHOLD_PX,
  dividerKeyAction,
  SIDEBAR_RESIZING_ATTR,
} from "@/lib/paneDivider"
import { beginLayoutGesture, endLayoutGesture } from "@/lib/layoutGesture"
import { useDividerDrag } from "@/hooks/use-divider-drag"
import {
  MAX_SIDEBAR_PX,
  MIN_SIDEBAR_PX,
  SIDEBAR_KEY_STEP_PX,
  sidebarResizeRelease,
  sidebarWidthToPx,
} from "@/lib/sidebarResize"
import {
  isWorkspaceUnreachable,
  openNewLauncher,
  selectSession,
  selectTerminal,
  terminalRowLanding,
  agentSortValue,
  setSidebarWidth,
  SIDEBAR_INITIAL_WIDTH,
  useDux,
} from "@/lib/store"
import type { ChangesSlice, SelectedTarget } from "@/lib/store"
import { cn } from "@/lib/utils"
import { useSidebarFloat } from "@/hooks/use-sidebar-float"
import { useIsNarrowComputerLayout } from "@/hooks/use-mobile"
import { WorkingGlyph } from "@/components/WorkingGlyph"
import type { PendingSlotTab } from "@/lib/agentTabs"
import type { ConfiguredDropPaste } from "@/lib/fileDrop"
import { providerMarkForSession } from "@/lib/providerMark"
import type { SessionView } from "@/lib/types"
import { sessionLabel } from "@/lib/agentWorkspace"
import {
  agentRowKey,
  selectedRowKey,
  terminalRowKey,
  useRevealSelectedRow,
} from "@/hooks/use-reveal-selected-row"

// Mouse hover on a rail icon floats the full sidebar instead of opening a
// tooltip, so rail tooltips open on keyboard focus only.
type RailIconHover = ReturnType<typeof useSidebarFloat>["iconHover"]

function CollapsedAgentIcon({
  session,
  projectName,
  changesCount,
  selected,
  hover,
  configured,
  pendingSlotTab,
}: {
  session: SessionView
  projectName: string
  changesCount: number | null
  selected: boolean
  hover: RailIconHover
  configured: ConfiguredDropPaste
  pendingSlotTab: Record<string, PendingSlotTab>
}) {
  const label = sessionLabel(session)
  const { working, dimmed, attention, typing, failed } = agentRowVisual(
    session.status,
    session.working,
    session.needs_attention,
    session.typing,
    session.turn_failed_unseen,
  )
  return (
    <SidebarMenuItem data-sidebar-row={agentRowKey(session.id)}>
      <SimpleTooltip
        content={
          <AgentVitalsTooltip
            session={session}
            projectName={projectName}
            changesCount={changesCount}
          />
        }
        side="right"
        openOnHover={false}
      >
        <SidebarMenuButton
          {...hover}
          isActive={selected}
          aria-label={projectName ? `${label} (${projectName})` : label}
          onClick={() => selectSession(session.id)}
          className={cn("touch-manipulation", dimmed && "opacity-70")}
        >
          <span
            aria-label={
              attention
                ? "Needs attention"
                : failed
                  ? "Failed"
                  : typing
                    ? "Typing"
                    : undefined
            }
            className="inline-flex shrink-0"
          >
            <WorkingGlyph
              mark={providerMarkForSession(configured, session, pendingSlotTab)}
              working={working}
              look={
                attention
                  ? ATTENTION_LOOK
                  : failed
                    ? FAILED_LOOK
                    : // Typing tints the rail icon violet (no pulse) so the
                      // icon-only rail still distinguishes typing from working.
                      typing
                      ? "text-dux-typing"
                      : "text-sidebar-accent-foreground"
              }
              className="size-4.5!"
            />
          </span>
        </SidebarMenuButton>
      </SimpleTooltip>
    </SidebarMenuItem>
  )
}

function CollapsedTerminalIcon({
  entry,
  selected,
  hover,
}: {
  entry: FlatTerminal
  selected: boolean
  hover: RailIconHover
}) {
  const { terminal, owner, ownerLabel, siblings } = entry
  if (entry.closing) {
    return <CollapsedClosingIcon entry={entry} selected={selected} hover={hover} />
  }
  const title =
    terminalForeground(terminal) === null
      ? "Terminal"
      : terminalTitle(terminal, siblings)
  const working = terminal.working && !terminal.typing
  return (
    <SidebarMenuItem data-sidebar-row={terminalRowKey(terminal)}>
      <SimpleTooltip
        content={
          <div className="flex flex-col gap-0.5">
            <span className="font-medium">{title}</span>
            <span>{ownerLabel}</span>
          </div>
        }
        side="right"
        openOnHover={false}
      >
        <SidebarMenuButton
          {...hover}
          isActive={selected}
          aria-label={`${title} (${ownerLabel})`}
          onClick={() => selectTerminal(terminalRowLanding(terminal.id), owner)}
          className="touch-manipulation"
        >
          <span
            aria-label={terminal.typing ? "Typing" : undefined}
            className="inline-flex shrink-0"
          >
            <WorkingGlyph
              icon={SquareTerminal}
              working={working}
              look={
                terminal.typing ? "text-dux-typing" : "text-sidebar-accent-foreground"
              }
              className="size-4.5!"
            />
          </span>
        </SidebarMenuButton>
      </SimpleTooltip>
    </SidebarMenuItem>
  )
}

// A terminal row whose every tab is closing: a click shows its closing card.
function CollapsedClosingIcon({
  entry: { terminal, owner, ownerLabel },
  selected,
  hover,
}: {
  entry: FlatTerminal
  selected: boolean
  hover: RailIconHover
}) {
  return (
    <SidebarMenuItem data-sidebar-row={terminalRowKey(terminal)}>
      <SimpleTooltip
        content={
          <div className="flex flex-col gap-0.5">
            <span className="font-medium">{terminal.label}</span>
            <span>{ownerLabel}</span>
            <span className={CLOSING_WORD.className}>{CLOSING_WORD.label}</span>
          </div>
        }
        side="right"
        openOnHover={false}
      >
        <SidebarMenuButton
          {...hover}
          isActive={selected}
          aria-label={`${terminal.label} (${ownerLabel}), ${CLOSING_WORD.label}`}
          onClick={() => selectTerminal(terminal.id, owner)}
          className="touch-manipulation"
        >
          <ClosingGlyph size="rail" />
        </SidebarMenuButton>
      </SimpleTooltip>
    </SidebarMenuItem>
  )
}

type RailEntry =
  | { kind: "agent"; session: SessionView; projectLabel: string }
  | { kind: "terminal"; entry: FlatTerminal }

function CollapsedAgentRail({
  entries,
  changes,
  selectedTarget,
  terminals,
  iconHover,
  configured,
  pendingSlotTab,
}: {
  entries: RailEntry[]
  changes: ChangesSlice
  selectedTarget: SelectedTarget | null
  /** Full terminal list, closing ones too, so a selected terminal tab maps back to its row. */
  terminals: readonly { id: string; row?: { id: string } }[]
  iconHover: RailIconHover
  configured: ConfiguredDropPaste
  pendingSlotTab: Record<string, PendingSlotTab>
}) {
  const selectedKey = selectedRowKey(selectedTarget, terminals)
  const railRef = useRevealSelectedRow(selectedKey)

  if (entries.length === 0) return null

  return (
    <SidebarGroup
      data-testid="collapsed-agent-rail"
      ref={railRef}
      // The rail gets its own bounded scrollable region, or SidebarContent's
      // icon-mode `overflow-hidden` clips a long agent list below the fold.
      className="hidden min-h-0 flex-1 overflow-y-auto no-scrollbar group-data-[collapsible=icon]:flex"
    >
      <SidebarGroupContent>
        <SidebarMenu>
          {entries.map((row) =>
            row.kind === "agent" ? (
              <CollapsedAgentIcon
                key={agentRowKey(row.session.id)}
                session={row.session}
                projectName={row.projectLabel}
                changesCount={changesCountFor(changes, row.session.id)}
                hover={iconHover}
                configured={configured}
                pendingSlotTab={pendingSlotTab}
                selected={
                  selectedTarget?.kind === "agent" &&
                  selectedTarget.sessionId === row.session.id
                }
              />
            ) : (
              <CollapsedTerminalIcon
                key={terminalRowKey(row.entry.terminal)}
                entry={row.entry}
                hover={iconHover}
                selected={selectedKey === terminalRowKey(row.entry.terminal)}
              />
            ),
          )}
        </SidebarMenu>
      </SidebarGroupContent>
    </SidebarGroup>
  )
}

// Desktop right-edge resize/expand handle; `expand` and `closes` override it
// to toggle the floating sidebar on narrow computer windows.
function SidebarResizeHandle({
  expand,
  closes = false,
}: {
  expand?: () => void
  closes?: boolean
}) {
  const { state, isMobile } = useSidebar()
  // A collapse unmounts the control the keyboard was standing on, so this carries
  // the focus intent across the swap. State, because the claim crosses components.
  const [focusOnMount, setFocusOnMount] = useState(false)
  const claimFocus = useCallback(() => setFocusOnMount(true), [])
  const releaseFocusClaim = useCallback(() => setFocusOnMount(false), [])

  if (state === "collapsed") {
    return isMobile ? null : (
      <SidebarExpandStrip
        focusOnMount={focusOnMount}
        onFocusClaimed={releaseFocusClaim}
        claimFocus={claimFocus}
        expand={expand}
        closes={closes}
      />
    )
  }
  return (
    <SidebarDragEdge
      focusOnMount={focusOnMount}
      onFocusClaimed={releaseFocusClaim}
      claimFocus={claimFocus}
    />
  )
}

function useFocusHandoff(
  focusOnMount: boolean,
  onFocusClaimed: () => void,
  target: React.RefObject<HTMLElement | null>,
) {
  useEffect(() => {
    if (!focusOnMount) return
    onFocusClaimed()
    target.current?.focus({ preventScroll: true })
  }, [focusOnMount, onFocusClaimed, target])
}

interface SidebarEdgeProps {
  focusOnMount: boolean
  onFocusClaimed: () => void
  claimFocus: () => void
}

function SidebarExpandStrip({
  focusOnMount,
  onFocusClaimed,
  claimFocus,
  expand,
  closes,
}: SidebarEdgeProps & { expand?: () => void; closes: boolean }) {
  const { setOpen } = useSidebar()
  const ref = useRef<HTMLButtonElement | null>(null)
  useFocusHandoff(focusOnMount, onFocusClaimed, ref)
  return (
    <button
      ref={ref}
      type="button"
      data-sidebar="expand-handle"
      aria-label={closes ? "Close sidebar" : "Expand sidebar"}
      // `detail` is 0 only for a keyboard-synthesised click. A keyboard expand
      // hands focus to the drag edge; a mouse click leaves focus where it is.
      onClick={(event) => {
        if (expand) {
          expand()
          return
        }
        if (event.detail === 0) claimFocus()
        setOpen(true)
      }}
      className={cn(
        DIVIDER_CHROME,
        // Stacking comes from the shared chrome, which both dividers wear.
        "absolute inset-y-0 -right-px",
        closes ? "cursor-w-resize" : "cursor-e-resize",
      )}
    />
  )
}

function SidebarDragEdge({
  focusOnMount,
  onFocusClaimed,
  claimFocus,
}: SidebarEdgeProps) {
  const { setOpen } = useSidebar()
  const { sidebarWidth } = useDux()

  // The live width, and the width the current gesture is measured from. Refs: both
  // change at pointer-move cadence and the listeners below are installed once.
  const widthRef = useRef(sidebarWidth)
  useEffect(() => {
    widthRef.current = sidebarWidth
  })
  const grabbedPxRef = useRef(sidebarWidthToPx(sidebarWidth))

  // The wrapper `--sidebar-width` lives on, resolved from the edge's own element:
  // it belongs to the sidebar primitive, several levels above this component.
  const wrapperRef = useRef<HTMLElement | null>(null)
  // The width the DOM is painted at, ahead of the store during a gesture. Every
  // path that ends one reads it, so a cancel leaves the sidebar where it was.
  const paintedRef = useRef(sidebarWidth)

  // The live width is painted onto the wrapper, not stored: a per-move store write
  // re-renders every `useDux` consumer. The store is written once, at the end.
  const paintWidth = useCallback((widthRem: string) => {
    paintedRef.current = widthRem
    wrapperRef.current?.style.setProperty("--sidebar-width", widthRem)
  }, [])

  // For a gesture's whole duration the width does not animate (a tween would trail
  // the finger) and the terminal owes one refit, at the geometry it settles on.
  const gestureRef = useRef(false)
  const beginGesture = useCallback(() => {
    if (gestureRef.current) return
    gestureRef.current = true
    wrapperRef.current?.setAttribute(SIDEBAR_RESIZING_ATTR, "")
    beginLayoutGesture()
  }, [])
  const endGesture = useCallback(() => {
    if (!gestureRef.current) return
    gestureRef.current = false
    wrapperRef.current?.removeAttribute(SIDEBAR_RESIZING_ATTR)
    endLayoutGesture()
  }, [])

  // Paint alongside the store write: if the committed width matches the last
  // stored value, React skips re-rendering --sidebar-width and leaves stale paint.
  const commit = (px: number): boolean => {
    const { widthRem, collapse } = sidebarResizeRelease(px)
    paintWidth(widthRem)
    setSidebarWidth(widthRem, true)
    if (collapse) setOpen(false)
    return collapse
  }

  // Whether the current gesture ever moved the sidebar at all, so a press that
  // went nowhere can put back exactly what it found.
  const draggedRef = useRef(false)

  const ref = useDividerDrag({
    onGrab: () => {
      grabbedPxRef.current = sidebarWidthToPx(widthRef.current)
      draggedRef.current = false
      paintedRef.current = widthRef.current
      beginGesture()
    },
    // Uses delta from grab point so off-centre presses in the grab band do not jump.
    onDrag: (deltaX) => {
      draggedRef.current = true
      const { widthRem } = sidebarResizeRelease(grabbedPxRef.current + deltaX)
      paintWidth(widthRem)
    },
    // A press under the shared drag threshold persists nothing and cannot collapse:
    // storage records a width the user chose, and a tap is not a choice.
    onDrop: (deltaX) => {
      if (Math.abs(deltaX) < DIVIDER_DRAG_THRESHOLD_PX) {
        if (draggedRef.current) {
          const { widthRem } = sidebarResizeRelease(grabbedPxRef.current)
          paintWidth(widthRem)
          setSidebarWidth(widthRem)
        }
        endGesture()
        return
      }
      commit(grabbedPxRef.current + deltaX)
      endGesture()
    },
    // A cancelled gesture persists nothing but still squares the store with what
    // the drag painted, or the next unrelated render puts the old width back.
    onCancel: () => {
      if (draggedRef.current) setSidebarWidth(paintedRef.current)
      endGesture()
    },
    onReset: () => void commit(sidebarWidthToPx(SIDEBAR_INITIAL_WIDTH)),
  })

  // A gesture must not outlive the edge that started it: the drag hook's teardown
  // calls no handler, so an edge unmounted mid-drag would hold the refit for good.
  useEffect(() => {
    wrapperRef.current =
      ref.current?.closest<HTMLElement>('[data-slot="sidebar-wrapper"]') ?? null
    return () => endGesture()
  }, [ref, endGesture])

  useFocusHandoff(focusOnMount, onFocusClaimed, ref)

  // The separator keyboard vocabulary in the sidebar's own units: 1rem a step,
  // not the library's 5% of the window, which would collapse it in one press.
  const onKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    const action = dividerKeyAction(event.key)
    if (!action) return
    event.preventDefault()
    if (action.kind === "toggle") {
      claimFocus()
      setOpen(false)
      return
    }
    const step = action.toEnd
      ? MAX_SIDEBAR_PX - MIN_SIDEBAR_PX
      : SIDEBAR_KEY_STEP_PX
    const collapsed = commit(
      sidebarWidthToPx(widthRef.current) + action.direction * step,
    )
    if (collapsed) claimFocus()
  }

  return (
    <div
      ref={ref}
      data-sidebar="resize-handle"
      role="separator"
      aria-label="Resize sidebar"
      aria-orientation="vertical"
      aria-valuemin={MIN_SIDEBAR_PX}
      aria-valuemax={MAX_SIDEBAR_PX}
      // Uses the committed width (accurate at rest for assistive tech); lags live
      // paint during a drag and catches up on release.
      aria-valuenow={Math.round(sidebarWidthToPx(sidebarWidth))}
      tabIndex={0}
      onKeyDown={onKeyDown}
      className={cn(DIVIDER_CHROME, "absolute inset-y-0 -right-px")}
    />
  )
}

export function AppSidebar() {
  const dux = useDux()
  const { spine, bootstrap, selectedTarget, changes } = dux
  const workspaceUnreachable = isWorkspaceUnreachable(dux)
  const sessions = spine?.sessions ?? []
  const projects = spine?.projects ?? []
  const { projectName } = partitionProjects(spine?.sidebar, projects, sessions)
  // Matches the expanded list's main-row order (including drags in flight)
  // without inheriting the list's search filter.
  const listInputs = overlaidListInputs({
    sessions,
    terminals: spine?.terminals ?? [],
    pendingAgentOrder: dux.pendingAgentOrder,
    pendingTerminalOrder: dux.pendingTerminalOrder,
    pendingTerminalPlacement: dux.pendingTerminalPlacement,
  })
  // A row whose every tab is closing sits where the list puts it.
  const closing = closingTerminalsOf(spine)
  const listTerminals = withClosingRows(
    foldTerminalRows(listInputs.terminals),
    closingListRows(closing, listInputs.terminals),
  )
  const decorated = new Map(
    assembleFlatTerminals(
      listTerminals,
      listInputs.sessions,
      projects,
      projectName,
      closing,
    ).map((entry) => [entry.terminal.id, entry]),
  )
  const railEntries: RailEntry[] = orderFlatRows(
    listInputs.sessions,
    listTerminals,
    agentSortValue(dux),
  ).main.map((row): RailEntry => {
    if (row.kind === "terminal") {
      return { kind: "terminal", entry: decorated.get(row.terminal.id)! }
    }
    // Empty project label signals a standalone agent so the tooltip names its folder.
    const projectId = workspaceProjectId(row.session.workspace)
    return {
      kind: "agent",
      session: row.session,
      projectLabel: projectId === null ? "" : projectName(projectId),
    }
  })

  const instanceTitle = resolveInstanceTitle(bootstrap?.title)

  // Floating mode widens this same Sidebar over the page while keeping
  // collapsed layout state intact, avoiding a duplicate tree.
  const { state, isMobile } = useSidebar()
  const {
    open: floatOpen,
    attachPanel,
    iconHover,
    show: showFloat,
    close: closeFloat,
  } = useSidebarFloat(state === "collapsed" && !isMobile)
  // Narrow computer windows keep the rail pinned (see DesktopShell), so expand
  // and collapse toggle the floating sidebar instead.
  const narrow = useIsNarrowComputerLayout()
  const { railExpand, collapse, showFromKeyboard, closeFromKeyboard } =
    useNarrowFloatKeyboard(narrow, floatOpen, showFloat, closeFloat)
  const onSelectSession = (sessionId: string | null) => {
    selectSession(sessionId)
    closeFloat()
  }
  const onSelectTerminal: typeof selectTerminal = (terminalId, owner) => {
    selectTerminal(terminalId, owner)
    closeFloat()
  }

  return (
    // The drag edge paints the right border; matching the primitive's variant
    // lets tailwind-merge drop its default border-r.
    <Sidebar
      ref={attachPanel}
      collapsible="icon"
      floatOpen={floatOpen}
      className="pt-[var(--dux-app-safe-top,env(safe-area-inset-top))] pb-[env(safe-area-inset-bottom)] group-data-[side=left]:border-r-0"
    >
      <SidebarHeader>
        <SidebarMenu>
          <SidebarMenuItem className="flex items-center gap-1">
            {/* overflow-visible in icon mode prevents clipping the corner connection dot. */}
            <SidebarMenuButton
              size="lg"
              aria-label="Go to home"
              onClick={() => selectSession(null)}
              className="flex-1 group-data-[collapsible=icon]:overflow-visible"
            >
              <span className="relative shrink-0">
                <img
                  src="/dux-logo.png"
                  alt="dux"
                  className="size-8 rounded-lg"
                />
                <ConnDot className="absolute -right-0.5 -bottom-0.5 ring-2 ring-sidebar" />
              </span>
              {/* Explicitly hidden in icon mode because overflow-visible disables clipping. */}
              <div className="flex min-w-0 flex-1 flex-col gap-0.5 leading-none group-data-[collapsible=icon]:hidden">
                <span className="truncate font-semibold">{instanceTitle}</span>
                <span className="text-sm text-sidebar-foreground/70">
                  {bootstrap?.dux_version}
                </span>
              </div>
            </SidebarMenuButton>
            <div className="shrink-0 group-data-[collapsible=icon]:hidden">
              <SidebarTrigger
                ref={collapse}
                onClick={
                  narrow
                    ? (event) => (event.detail === 0 ? closeFromKeyboard() : closeFloat())
                    : undefined
                }
              />
            </div>
          </SidebarMenuItem>
          {/* Rail-only reopen trigger, since the logo row is too narrow while collapsed. */}
          <SidebarMenuItem className="hidden group-data-[collapsible=icon]:flex group-data-[collapsible=icon]:justify-center">
            <SidebarTrigger
              ref={railExpand}
              label="Expand sidebar"
              size="md"
              onClick={
                narrow
                  ? (event) => (event.detail === 0 ? showFromKeyboard() : showFloat())
                  : undefined
              }
            />
          </SidebarMenuItem>
        </SidebarMenu>
      </SidebarHeader>

      <SidebarContent>
        <div className="flex min-h-0 flex-1 flex-col group-data-[collapsible=icon]:hidden">
          <FlatAgentList
            handlers={{ onSelectSession, onSelectTerminal }}
          />
        </div>

        <CollapsedAgentRail
          entries={railEntries}
          changes={changes}
          selectedTarget={selectedTarget}
          terminals={[...(spine?.terminals ?? []), ...closing]}
          iconHover={iconHover}
          configured={bootstrap?.provider_drop_paste}
          pendingSlotTab={dux.pendingSlotTab}
        />
      </SidebarContent>

      <SidebarFooter
        className={
          workspaceUnreachable ? "group-data-[collapsible=icon]:hidden" : undefined
        }
      >
        <div className="flex flex-col items-stretch gap-2 group-data-[collapsible=icon]:items-center group-data-[collapsible=icon]:justify-center">
          <LauncherCorner className="group-data-[collapsible=icon]:hidden" />
          {/* Shown on the rail only, where the launcher corner is folded away. */}
          {workspaceUnreachable ? null : (
            <div className="hidden flex-none group-data-[collapsible=icon]:flex">
              <ActionButton purpose="primary" icon={Plus} iconOnly onClick={openNewLauncher}>
                New…
              </ActionButton>
            </div>
          )}
        </div>
      </SidebarFooter>
      <SidebarResizeHandle
        expand={narrow ? (floatOpen ? closeFloat : showFloat) : undefined}
        closes={narrow && floatOpen}
      />
    </Sidebar>
  )
}

// How many frames a focus move waits for the button it is aimed at to be laid
// out; the fold that swaps the rail and the full sidebar runs well inside it.
const FOCUS_WAIT_FRAMES = 60

// Polls animation frames until `target` matches the `floating` layout state,
// since collapse and rail-expand buttons are hidden in opposite states.
function focusWhenShown(
  target: React.RefObject<HTMLElement | null>,
  floating: boolean,
): () => void {
  let frame = 0
  let left = FOCUS_WAIT_FRAMES
  const attempt = () => {
    const el = target.current
    if (el && (el.closest("[data-floating]") !== null) === floating) {
      el.focus({ preventScroll: true })
      return
    }
    if (--left > 0) frame = requestAnimationFrame(attempt)
  }
  frame = requestAnimationFrame(attempt)
  return () => cancelAnimationFrame(frame)
}

// Handles the sidebar shortcut and focus handoff for the narrow-layout float,
// since toggling hides the button that held focus.
function useNarrowFloatKeyboard(
  narrow: boolean,
  floatOpen: boolean,
  showFloat: () => void,
  closeFloat: () => void,
) {
  const railExpand = useRef<HTMLButtonElement | null>(null)
  const collapse = useRef<HTMLButtonElement | null>(null)
  const fromKeyboard = useRef(false)
  const showFromKeyboard = useCallback(() => {
    fromKeyboard.current = true
    showFloat()
  }, [showFloat])
  const closeFromKeyboard = useCallback(() => {
    fromKeyboard.current = true
    closeFloat()
  }, [closeFloat])

  useEffect(() => {
    if (!narrow) return
    const onKeyDown = (event: KeyboardEvent) => {
      if (!isSidebarShortcut(event)) return
      if (floatOpen) closeFromKeyboard()
      else showFromKeyboard()
    }
    window.addEventListener("keydown", onKeyDown)
    return () => window.removeEventListener("keydown", onKeyDown)
  }, [narrow, floatOpen, showFromKeyboard, closeFromKeyboard])

  useEffect(() => {
    if (!fromKeyboard.current) return
    if (floatOpen) return focusWhenShown(collapse, true)
    fromKeyboard.current = false
    // A press elsewhere that closed it put focus where it meant to.
    const active = document.activeElement
    const panel = railExpand.current?.closest('[data-slot="sidebar"]')
    if (active && active !== document.body && !panel?.contains(active)) return
    return focusWhenShown(railExpand, false)
  }, [floatOpen])

  return { railExpand, collapse, showFromKeyboard, closeFromKeyboard }
}
