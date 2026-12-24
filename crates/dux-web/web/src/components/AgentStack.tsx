import { ClosingTabCard, ClosingTerminalCard } from "@/components/ClosingCard"
import {
  Suspense,
  useCallback,
  useLayoutEffect,
  useRef,
  useState,
  type ReactNode,
} from "react"
import type { GroupImperativeHandle, Layout } from "react-resizable-panels"

import { AgentTabsStrip } from "@/components/AgentTabsStrip"
import { ChunkBoundary } from "@/components/ChunkBoundary"
import { DockStrip } from "@/components/DockStrip"
import { DormantTabSurface } from "@/components/DormantTabSurface"
import { LazyTerminalStack } from "@/components/LazyTerminalPane"
import {
  StackLayoutControl,
  type LayoutControlPlacement,
} from "@/components/StackLayoutControl"
import { StoppedAgentBand, StoppedAgentShortCard } from "@/components/StoppedAgentParts"
import { TheaterChrome } from "@/components/TheaterChrome"
import { TheaterPill } from "@/components/TheaterPill"
import { DockDivider } from "@/components/DockDivider"
import { ResizablePanel, ResizablePanelGroup } from "@/components/ui/resizable"
import type { StackPartSpec } from "@/components/TerminalStack"
import {
  applyLayoutAction,
  type ComputerLayout,
  type LayoutAction,
} from "@/lib/layoutModel"
import {
  DIVIDER_STORAGE_KEYS,
  readStoredPanePercent,
  writeStoredPanePercent,
} from "@/lib/paneDivider"
import {
  chooseStackPart,
  reconcileStackPart,
  setStackLayout,
  settleStackOpening,
} from "@/lib/store"
import { useAgentRowWatch } from "@/lib/paneCover"
import { cn } from "@/lib/utils"
import type { SessionView } from "@/lib/types"

import type { AgentStackModel } from "./agentStackModel"
import {
  NOT_TYPING_CLASS,
  STACK_PART_MIN_PERCENT,
  dividerRelease,
  panelSizes,
} from "./agentStackLayout"
import type { SelectedTarget } from "./terminalAreaModel"

const AGENT_PANEL = "stack-agent"
const DOCK_PANEL = "stack-dock"
const SPLIT_DEFAULT_PERCENT = 50

function readSplitPercent(): number {
  return readStoredPanePercent(
    DIVIDER_STORAGE_KEYS.stackAgentPercent,
    SPLIT_DEFAULT_PERCENT,
    STACK_PART_MIN_PERCENT,
    100 - STACK_PART_MIN_PERCENT,
  )
}

// Vertical split of an agent tab and its optional terminal dock; folded
// parts stay mounted at split height and clipped so PTYs keep a real grid.
export function AgentStack({
  model,
  session,
  target,
  theater,
  maxTabs,
  terminalEpoch,
}: {
  model: AgentStackModel
  session: SessionView
  target: SelectedTarget
  theater: boolean
  maxTabs: number | undefined
  terminalEpoch: number
}) {
  const { sessionId, layout, dock, parts: on } = model
  const liveDock = dock.length > 0
  // A dock of closing terminals alone still draws its strip, folded under the agent.
  const hasDock = liveDock || model.dockClosing.length > 0
  // Non-drivers see the take-over card without dock chrome or divider; parts
  // stay mounted so taking over restores the stack in place.
  const { watched: watching } = useAgentRowWatch(sessionId)
  const underCard = watching && hasDock

  // Layout effect so the settled opening layout applies before first paint.
  const opening = model.openingToSettle
  useLayoutEffect(() => {
    if (opening !== null) settleStackOpening(sessionId, opening)
  }, [sessionId, opening])

  // Sync the effective typing target back to the store so controls outside
  // the stack (header Macros, menus, theater pill) target the same PTY.
  const { chosenPtyId, typingPtyId } = model
  useLayoutEffect(() => {
    if (typingPtyId !== null && typingPtyId !== chosenPtyId) {
      reconcileStackPart(sessionId, typingPtyId)
    }
  }, [sessionId, chosenPtyId, typingPtyId])

  const onLayoutAction = (action: LayoutAction) =>
    setStackLayout(sessionId, applyLayoutAction(layout, action))

  const [splitPercent, setSplitPercent] = useState(readSplitPercent)
  const [agentHeaderPx, setAgentHeaderPx] = useState(0)

  const agentHeader = model.agentStopped ? (
    <StoppedAgentBand
      sessionId={sessionId}
      slotTab={session.tabs.find((t) => t.id === model.slotTabId)}
      // Unless the short card on screen carries the agent's Start: the card of
      // any other tab starts that tab alone.
      withStart={!(on.agent && model.agentCard === "short")}
    />
  ) : (watching ? model.agentStripShown : model.stripsShown) ? (
    <AgentTabsStrip session={session} activeTabId={model.tabId} maxTabs={maxTabs} />
  ) : null
  const dockHeader =
    hasDock && model.stripsShown && !watching ? (
      <DockStrip
        sessionId={sessionId}
        terminals={dock}
        closing={model.dockClosing}
        activeTerminal={model.activeTerminal ?? model.closingTerminal?.id ?? null}
        unlisted={model.unlistedTerminal}
        // With no terminal running there is no layout to change.
        layout={liveDock ? layout : undefined}
        onLayoutAction={liveDock ? onLayoutAction : undefined}
      />
    ) : null

  const overlay = theater ? (
    <TheaterPill target={target} session={session} />
  ) : model.stripsShown || !hasDock || watching ? null : (
    <StackLayoutControl
      session={session}
      layout={layout}
      placement={layoutControlPlacement(layout, splitPercent, agentHeaderPx)}
      onLayoutAction={onLayoutAction}
    />
  )

  const stackParts: StackPartSpec[] = []
  if (on.agentLiveSocket) {
    stackParts.push({
      slot: "agent",
      // A reconnect replaces the agent's process, so its part re-attaches.
      instance: `${model.tabId}:${terminalEpoch}`,
      kind: "agent",
      id: model.tabId,
      sessionId,
      onScreen: on.agent,
    })
  }
  if (model.activeTerminal !== null) {
    stackParts.push({
      slot: "dock",
      instance: model.activeTerminal,
      kind: "terminal",
      id: model.activeTerminal,
      owner: { kind: "session", sessionId },
      onScreen: on.dock,
    })
  }
  // Unlike live PTY parts above, cards unmount when folded away (no socket to preserve).
  const showCard = model.tab !== undefined && on.agent && model.agentCard !== null
  const agentCard =
    model.closingTab !== undefined && on.agent ? (
      <ClosingTabCard sessionId={sessionId} tab={model.closingTab} />
    ) : !showCard || model.tab === undefined ? null : model.agentCard === "short" ? (
    <StoppedAgentShortCard sessionId={sessionId} tab={model.tab} />
  ) : (
    <DormantTabSurface
      sessionId={sessionId}
      tabId={model.tab.id}
      provider={model.tab.provider}
      lastRunFailed={model.tab.last_run_failed === true}
      lastRunVerdict={model.tab.last_run_verdict}
      conversationTracked={model.tab.conversation_tracked === true}
      startNote={model.tab.start_note ?? null}
    />
  )

  const dockCard =
    model.closingTerminal !== undefined && on.dock ? (
      <ClosingTerminalCard terminal={model.closingTerminal} row={{ sessionId }} />
    ) : null

  return (
    <ChunkBoundary area="pane" resetKey={`${sessionId}:${model.typingPtyId}`}>
      <Suspense fallback={null}>
        <LazyTerminalStack
          parts={stackParts}
          overlay={overlay}
          typingTarget={model.typingPtyId}
          onChooseTypingTarget={(ptyId) => chooseStackPart(sessionId, ptyId)}
          // Start the take-over card below the tab strip, except when stopped so it
          // also covers the stopped band's Start control.
          cardOverStack={hasDock}
          cardTopPx={underCard && !model.agentStopped ? agentHeaderPx : 0}
          arrange={(rendered, typingTarget) => (
            <StackSplit
              layout={layout}
              hasDock={hasDock}
              theater={theater}
              divider={!theater && !watching}
              underCard={underCard}
              headerUnderCard={underCard && model.agentStopped}
              splitPercent={splitPercent}
              onSplitPercent={setSplitPercent}
              onFold={(fold) => setStackLayout(sessionId, fold)}
              agentHeader={agentHeader}
              agentHeaderPx={agentHeaderPx}
              onAgentHeaderPx={setAgentHeaderPx}
              dockHeader={dockHeader}
              agent={rendered.agent ?? agentCard}
              dock={rendered.dock ?? dockCard}
              agentOnScreen={on.agent}
              dockOnScreen={on.dock}
              greyAgent={
                layout === "split" && rendered.agent !== undefined && typingTarget !== model.tabId
              }
              greyDock={
                layout === "split" &&
                rendered.dock !== undefined &&
                typingTarget !== model.activeTerminal
              }
            />
          )}
        />
      </Suspense>
    </ChunkBoundary>
  )
}

function layoutControlPlacement(
  layout: ComputerLayout,
  splitPercent: number,
  agentHeaderPx: number,
): LayoutControlPlacement {
  switch (layout) {
    case "split":
      return { kind: "divider", agentPercent: splitPercent }
    case "agent":
      return { kind: "bottom" }
    case "terminal":
      return { kind: "top", belowPx: agentHeaderPx }
  }
}

function StackSplit({
  layout,
  hasDock,
  theater,
  divider,
  underCard,
  headerUnderCard,
  splitPercent,
  onSplitPercent,
  onFold,
  agentHeader,
  agentHeaderPx,
  onAgentHeaderPx,
  dockHeader,
  agent,
  dock,
  agentOnScreen,
  dockOnScreen,
  greyAgent,
  greyDock,
}: {
  layout: ComputerLayout
  hasDock: boolean
  theater: boolean
  divider: boolean
  underCard: boolean
  headerUnderCard: boolean
  splitPercent: number
  onSplitPercent: (percent: number) => void
  onFold: (layout: ComputerLayout) => void
  agentHeader: ReactNode
  agentHeaderPx: number
  onAgentHeaderPx: (px: number) => void
  dockHeader: ReactNode
  agent: ReactNode
  dock: ReactNode
  agentOnScreen: boolean
  dockOnScreen: boolean
  greyAgent: boolean
  greyDock: boolean
}) {
  const groupRef = useRef<GroupImperativeHandle | null>(null)
  const [groupPx, setGroupPx] = useState(0)
  const [dockHeaderPx, setDockHeaderPx] = useState(0)
  const groupEl = useObservedHeight(setGroupPx)
  const agentHeaderEl = useObservedHeight(onAgentHeaderPx)
  const dockHeaderEl = useObservedHeight(setDockHeaderPx)

  const sizes = panelSizes(layout, hasDock, splitPercent, {
    group: groupPx,
    agentHeader: agentHeaderPx,
    dockHeader: dockHeaderPx,
  })
  const split = layout === "split" && hasDock
  // Guards onLayoutChanged until setLayout pushes the split sizes, ignoring
  // react-resizable-panels' intermediate clamp of the prior folded layout.
  const pushedSplit = useRef(false)
  // Delays setLayout by one commit when the dock mounts or unmounts; the
  // panel library throws if setLayout names an unregistered panel.
  const [groupHasDock, setGroupHasDock] = useState(hasDock)
  const agentSize = sizes.agent
  useLayoutEffect(() => {
    if (groupHasDock !== hasDock) {
      // The second render is the point: it is the one the group registers in.
      // eslint-disable-next-line react-hooks/set-state-in-effect
      setGroupHasDock(hasDock)
      pushedSplit.current = false
      return
    }
    if (hasDock) {
      groupRef.current?.setLayout({ [AGENT_PANEL]: agentSize, [DOCK_PANEL]: 100 - agentSize })
    }
    pushedSplit.current = split
  }, [hasDock, groupHasDock, agentSize, split])

  const onLayoutChanged = (next: Layout) => {
    if (!split || !pushedSplit.current) return
    const release = dividerRelease(
      next[AGENT_PANEL] ?? splitPercent,
      next[DOCK_PANEL] ?? 100 - splitPercent,
    )
    if ("fold" in release) {
      onFold(release.fold)
      return
    }
    if (release.persist === splitPercent) return
    onSplitPercent(release.persist)
    writeStoredPanePercent(DIVIDER_STORAGE_KEYS.stackAgentPercent, release.persist)
  }

  // Container-query height keeps a folded PTY at its split size.
  const foldedBox = (share: number) =>
    ({ height: `${share}cqh` }) as React.CSSProperties

  return (
    <div ref={groupEl} className="relative h-full min-h-0 w-full [container-type:size]">
      <ResizablePanelGroup
        orientation="vertical"
        groupRef={groupRef}
        disabled={!split}
        onLayoutChanged={onLayoutChanged}
      >
        <ResizablePanel
          id={AGENT_PANEL}
          defaultSize={`${sizes.agent}%`}
          minSize={split ? `${STACK_PART_MIN_PERCENT}%` : "0%"}
          collapsible={split}
          collapsedSize="0%"
        >
          <div className="relative flex h-full min-h-0 flex-col overflow-hidden">
            <div ref={agentHeaderEl} className="shrink-0" inert={headerUnderCard}>
              <TheaterChrome hidden={theater}>{agentHeader}</TheaterChrome>
            </div>
            <PartBox
              onScreen={agentOnScreen}
              folded={foldedBox(splitPercent)}
              grey={greyAgent}
              inert={underCard}
              testId="stack-agent-box"
            >
              {agent}
            </PartBox>
          </div>
        </ResizablePanel>
        {hasDock ? (
          <>
            {divider ? <DockDivider disabled={!split} /> : null}
            <ResizablePanel
              id={DOCK_PANEL}
              defaultSize={`${100 - sizes.agent}%`}
              minSize={split ? `${STACK_PART_MIN_PERCENT}%` : "0%"}
              collapsible={split}
              collapsedSize="0%"
            >
              <div className="relative flex h-full min-h-0 flex-col overflow-hidden">
                <div ref={dockHeaderEl} className="shrink-0">
                  <TheaterChrome hidden={theater}>{dockHeader}</TheaterChrome>
                </div>
                <PartBox
                  onScreen={dockOnScreen}
                  folded={foldedBox(100 - splitPercent)}
                  grey={greyDock}
                  inert={underCard}
                  testId="stack-dock-box"
                >
                  {dock}
                </PartBox>
              </div>
            </ResizablePanel>
          </>
        ) : null}
      </ResizablePanelGroup>
    </div>
  )
}

function PartBox({
  onScreen,
  folded,
  grey,
  inert,
  testId,
  children,
}: {
  onScreen: boolean
  folded: React.CSSProperties
  grey: boolean
  inert: boolean
  testId: string
  children: ReactNode
}) {
  return (
    <div
      data-testid={testId}
      data-on-screen={onScreen}
      inert={inert}
      className={cn(
        onScreen
          ? "relative flex min-h-0 w-full flex-1 flex-col"
          : "absolute inset-x-0 top-full flex flex-col",
        // Applied to the terminal box only so the tab strip stays un-dimmed.
        grey && NOT_TYPING_CLASS,
      )}
      style={onScreen ? undefined : folded}
    >
      {children}
    </div>
  )
}

function useObservedHeight(
  onHeight: (px: number) => void,
): (el: HTMLElement | null) => void {
  const observer = useRef<ResizeObserver | null>(null)
  return useCallback(
    (el: HTMLElement | null) => {
      observer.current?.disconnect()
      observer.current = null
      if (el === null) return
      onHeight(el.getBoundingClientRect().height)
      if (typeof ResizeObserver === "undefined") return
      observer.current = new ResizeObserver(() => onHeight(el.getBoundingClientRect().height))
      observer.current.observe(el)
    },
    [onHeight],
  )
}
