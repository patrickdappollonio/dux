import { Plus, SquareTerminal } from "lucide-react"
import type * as React from "react"
import { useCallback, useEffect, useRef, useState } from "react"

import { agentRowVisual } from "@/lib/agentRow"

import { LauncherCorner } from "@/components/LauncherCorner"
import { AgentVitalsTooltip } from "@/components/AgentVitalsTooltip"
import { ConnDot } from "@/components/ConnDot"
import { FlatAgentList } from "@/components/FlatAgentList"
import { SimpleTooltip } from "@/components/SimpleTooltip"
import { Button } from "@/components/ui/button"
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
import { assembleFlatTerminals, foldTerminalRows, type FlatTerminal } from "@/lib/flatTerminals"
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
import type { SessionView, TerminalView } from "@/lib/types"
import { sessionLabel } from "@/lib/agentWorkspace"
import {
  agentRowKey,
  selectedRowKey,
  terminalRowKey,
  useRevealSelectedRow,
} from "@/hooks/use-reveal-selected-row"

// The icon rail replaces the flat agent list at `collapsible="icon"` width: the
// list's main rows, agents and project and standalone terminals, in the list's
// order under the active sort, with the same cues and selection. The Inactive
// tail stays off the rail, so a selected inactive agent has no icon here.
//
// A mouse resting on an icon floats the whole sidebar over the page instead of a
// card, so the icons' cards open for keyboard focus alone.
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
  const { working, dimmed, attention, typing } = agentRowVisual(
    session.status,
    session.working,
    session.needs_attention,
    session.typing,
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
              attention ? "Needs attention" : typing ? "Typing" : undefined
            }
            className="inline-flex shrink-0"
          >
            {/* The same glyph cue as the sidebar list's row: every stop, a
                higher state taking over included, finishes the bounce at rest
                while the pulse yields at once, and the new look eases in once
                the glyph has landed. */}
            <WorkingGlyph
              mark={providerMarkForSession(configured, session, pendingSlotTab)}
              working={working}
              look={
                attention
                  ? "text-cyan-100 motion-safe:animate-attention-pulse motion-reduce:animate-none"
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
  // The expanded row's title: a plain "Terminal" while the shell is idle, the
  // foreground app once one runs.
  const title =
    terminalForeground(terminal) === null
      ? "Terminal"
      : terminalTitle(terminal, siblings)
  // The row's cue ladder: typing outranks working, and the glyph hands over.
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

// One icon of the rail: an agent with its tooltip's project line, or a
// terminal decorated for its row.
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
  /** The list's main rows, in its order. */
  entries: RailEntry[]
  changes: ChangesSlice
  selectedTarget: SelectedTarget | null
  /** Every terminal, which names the row a selected terminal is a tab of. */
  terminals: readonly TerminalView[]
  iconHover: RailIconHover
  configured: ConfiguredDropPaste
  pendingSlotTab: Record<string, PendingSlotTab>
}) {
  // The rail scrolls on its own, so it reveals a newly selected agent too.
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

// Edge affordance on the sidebar's right edge: drag-to-resize when expanded,
// click-to-expand when collapsed, desktop only. The gesture is the Changes
// divider's shared one; only the band and the collapse target differ.
// `expand` stands in for expanding where the sidebar must stay at its rail, and
// `closes` says that a press on the strip closes the sidebar floated there.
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

// Take a pending focus handoff, once, on mount.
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

  // Every way of moving this divider ends here, so none can disagree about the
  // band or the snap. The paint and the store write carry the SAME value, or a
  // committed width equal to the last rendered one leaves the paint standing.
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
    // Live and unpersisted: the width follows the DELTA from the press, so a press
    // off centre in the grab band does not teleport the divider on the first move.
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
    // Back to the width the page loaded with, which is exactly what the
    // Changes divider's double-click restores on its side.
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
      // The COMMITTED width, correct at rest, which is when assistive technology
      // reads it; during a drag it lags the painted width and catches up at the end.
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
  const sessions = spine?.sessions ?? []
  const projects = spine?.projects ?? []
  const { projectName } = partitionProjects(spine?.sidebar, projects, sessions)
  // The expanded list's main rows in its order, drags in flight included; the
  // search box filters only that list, so the rail never inherits a half-typed
  // query.
  const listInputs = overlaidListInputs({
    sessions,
    terminals: spine?.terminals ?? [],
    pendingAgentOrder: dux.pendingAgentOrder,
    pendingTerminalOrder: dux.pendingTerminalOrder,
    pendingTerminalPlacement: dux.pendingTerminalPlacement,
  })
  // One icon per terminal row, as the list has one row for it.
  const listTerminals = foldTerminalRows(listInputs.terminals)
  const decorated = new Map(
    assembleFlatTerminals(
      listTerminals,
      listInputs.sessions,
      projects,
      projectName,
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
    // The tooltip's project line, empty for an agent with no project; the
    // tooltip drops the separator with it and names the folder instead.
    const projectId = workspaceProjectId(row.session.workspace)
    return {
      kind: "agent",
      session: row.session,
      projectLabel: projectId === null ? "" : projectName(projectId),
    }
  })

  const instanceTitle = resolveInstanceTitle(bootstrap?.title)

  // The rail's floating sidebar is this same sidebar, widened over the page by
  // the primitive while the collapsed state and the layout stay put, so every
  // section is the expanded one and nothing is rendered twice.
  const { state, isMobile } = useSidebar()
  const {
    open: floatOpen,
    attachPanel,
    iconHover,
    show: showFloat,
    close: closeFloat,
  } = useSidebarFloat(state === "collapsed" && !isMobile)
  // The computer layout chosen on a window this narrow keeps the rail (see
  // DesktopShell), so its expand and collapse buttons open and close this
  // floating sidebar instead.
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
    // The drag edge paints this sidebar's right border, so the container must not
    // draw a second one; the same variant lets tailwind-merge drop the primitive's.
    <Sidebar
      ref={attachPanel}
      collapsible="icon"
      floatOpen={floatOpen}
      className="pt-[var(--dux-app-safe-top,env(safe-area-inset-top))] pb-[env(safe-area-inset-bottom)] group-data-[side=left]:border-r-0"
    >
      <SidebarHeader>
        <SidebarMenu>
          <SidebarMenuItem className="flex items-center gap-1">
            {/* overflow-visible in icon mode so the collapsed logo's corner
                connection dot is not clipped by the button's rounded box.
                Clicking the brand block goes HOME: selectSession(null) clears
                the selected target (the center pane falls back to the Welcome
                tips, no PTY attached) and rewrites the URL hash back to root,
                the same clear path an agent exit takes. */}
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
              {/* Hidden in icon mode: with overflow-visible (for the dot) the
                  title would otherwise spill past the narrow rail. */}
              <div className="flex min-w-0 flex-1 flex-col gap-0.5 leading-none group-data-[collapsible=icon]:hidden">
                <span className="truncate font-semibold">{instanceTitle}</span>
                <span className="text-sm text-sidebar-foreground/70">
                  {bootstrap?.dux_version}
                </span>
              </div>
            </SidebarMenuButton>
            {/* Collapse toggle: shown only while expanded. When collapsed it
                hides (the row is too narrow) and the rail trigger below takes
                over so the sidebar can still be reopened without the edge handle. */}
            <SidebarTrigger
              ref={collapse}
              onClick={
                narrow
                  ? (event) => (event.detail === 0 ? closeFromKeyboard() : closeFloat())
                  : undefined
              }
              className="shrink-0 group-data-[collapsible=icon]:hidden"
            />
          </SidebarMenuItem>
          {/* Rail-only expand button: visible ONLY when collapsed, centered under
              the logo, so there is always a discoverable control to reopen the
              sidebar (the edge handle alone was too easy to miss). */}
          <SidebarMenuItem className="hidden group-data-[collapsible=icon]:flex group-data-[collapsible=icon]:justify-center">
            <SidebarTrigger
              ref={railExpand}
              aria-label="Expand sidebar"
              onClick={
                narrow
                  ? (event) => (event.detail === 0 ? showFromKeyboard() : showFloat())
                  : undefined
              }
              className="size-8"
            />
          </SidebarMenuItem>
        </SidebarMenu>
      </SidebarHeader>

      <SidebarContent>
        {/* The flat agent list: hidden at icon width, where the rail takes over. */}
        <div className="flex min-h-0 flex-1 flex-col group-data-[collapsible=icon]:hidden">
          <FlatAgentList
            handlers={{ onSelectSession, onSelectTerminal }}
          />
        </div>

        {/* Icon rail: only visible at icon width, flattened to agents. */}
        <CollapsedAgentRail
          entries={railEntries}
          changes={changes}
          selectedTarget={selectedTarget}
          terminals={spine?.terminals ?? []}
          iconHover={iconHover}
          configured={bootstrap?.provider_drop_paste}
          pendingSlotTab={dux.pendingSlotTab}
        />
      </SidebarContent>

      <SidebarFooter>
        <div className="flex flex-col items-stretch gap-2 group-data-[collapsible=icon]:items-center group-data-[collapsible=icon]:justify-center">
          {/* The launcher corner: the shared component, never a copy. */}
          <LauncherCorner className="group-data-[collapsible=icon]:hidden" />
          {/* Collapsed rail: the same button as a bare +, too narrow for the
              words, opening the same New dialog. */}
          <Button
            size="sm"
            aria-label="New…"
            onClick={openNewLauncher}
            className="hidden size-8 flex-none p-0 pointer-coarse:size-10 group-data-[collapsible=icon]:flex"
          >
            <Plus />
          </Button>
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

// Focus `target` once it is in the layout `floating` names: the collapse button
// shows only while the sidebar floats, the rail's expand button only once the
// fold back to the rail is over.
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

// The keyboard's way into and out of the sidebar the narrow computer layout
// floats: the sidebar shortcut floats and closes it as its buttons do, a float
// the keyboard opened takes focus to its collapse button, and closing one hands
// focus back to the rail's expand button rather than leaving it on the page,
// since the button that held it is hidden by the press.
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
