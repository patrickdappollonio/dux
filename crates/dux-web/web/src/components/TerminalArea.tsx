import { Suspense, useState, type ReactNode } from "react"

import { RouteNotFoundScreen } from "@/components/RouteNotFoundScreen"
import { AgentStack } from "@/components/AgentStack"
import { AgentTabsStrip } from "@/components/AgentTabsStrip"
import { ChunkBoundary } from "@/components/ChunkBoundary"
import { DormantTabSurface } from "@/components/DormantTabSurface"
import { LazyTerminalPane } from "@/components/LazyTerminalPane"
import { PrBanner } from "@/components/PrBanner"
import { TheaterChrome } from "@/components/TheaterChrome"
import { TheaterPill } from "@/components/TheaterPill"
import { TerminalRowStrip } from "@/components/TerminalRowStrip"
import { useTerminalRow } from "@/hooks/use-terminal-row"
import { Welcome } from "@/components/Welcome"
import { shouldShowTabStrip } from "@/lib/agentTabs"
import { prKeyOf, samePrKey, sessionPrs } from "@/lib/pr"
import { openPullRequests, toggleHideFinishedPullRequests, useDux } from "@/lib/store"
import type { Bootstrap } from "@/lib/bootstrapApi"
import { readStackMemory } from "@/lib/stackMemory"
import { ownerSessionId } from "@/lib/terminalOwner"
import type { AgentTabView, PrKeyView, PrView, SessionView } from "@/lib/types"

import { agentStackModel } from "./agentStackModel"
import { terminalAreaModel, type SelectedTarget } from "./terminalAreaModel"

function PrLane({
  sessionId,
  prs,
  cursors,
  onCursor,
  atBottom,
  position,
  finishedHidden,
}: {
  sessionId: string | null
  prs: PrView[]
  cursors: PrCursors
  onCursor: (sessionId: string, key: PrKeyView) => void
  atBottom: boolean
  position: "top" | "bottom"
  finishedHidden: boolean
}) {
  if (!sessionId || prs.length === 0 || atBottom !== (position === "bottom")) return null
  return (
    <PrBanner
      prs={prs}
      cursor={cursors[sessionId] ?? null}
      onCursor={(key) => onCursor(sessionId, key)}
      onManage={() => openPullRequests(sessionId)}
      finished={{ hidden: finishedHidden, onToggle: toggleHideFinishedPullRequests }}
      position={position}
    />
  )
}

// Which pull request the banner was stepped to, per agent. Display-only and
// this tab's own: it writes nothing, is not shared with any other surface, and
// a reload starts every agent on its first pull request again.
type PrCursors = Readonly<Record<string, PrKeyView>>

// The cursors whose pull request the agent still shows, the same object when
// every one of them does. A cursor kept past its pull request leaving would
// jump the banner back to it if it were ever shown again.
function keepListedCursors(cursors: PrCursors, sessions: readonly SessionView[]): PrCursors {
  const kept = Object.entries(cursors).filter(([sessionId, key]) => {
    const session = sessions.find((s) => s.id === sessionId)
    return (
      session !== undefined &&
      sessionPrs(session).some((pr) => {
        const own = prKeyOf(pr)
        return own !== null && samePrKey(own, key)
      })
    )
  })
  return kept.length === Object.keys(cursors).length ? cursors : Object.fromEntries(kept)
}

function AgentTabLane({
  target,
  session,
  tabs,
  bootstrap,
}: {
  target: SelectedTarget
  session: SessionView | undefined
  tabs: AgentTabView[]
  bootstrap: Bootstrap | null
}) {
  if (target.kind !== "agent" || !session) return null
  if (!shouldShowTabStrip(tabs, bootstrap?.always_show_tab_strip ?? false)) {
    return null
  }
  return (
    <AgentTabsStrip
      session={session}
      activeTabId={target.tabId}
      maxTabs={bootstrap?.agent_tabs_max}
    />
  )
}

// The strip of a project or standalone terminal row, above its terminal, in
// the place an agent's tab strip takes. None for a terminal no row is known for.
function TerminalRowLane({
  target,
  bootstrap,
}: {
  target: Extract<SelectedTarget, { kind: "terminal" }>
  bootstrap: Bootstrap | null
}) {
  const row = useTerminalRow(target.terminalId)
  if (row === null) return null
  return (
    <TerminalRowStrip
      rowId={row.rowId}
      owner={target.owner}
      tabs={row.tabs}
      activeTerminal={target.terminalId}
      maxTabs={bootstrap?.agent_tabs_max}
      unlisted={row.unlisted}
    />
  )
}

function LiveTerminalPane({
  target,
  paneKey,
  targetId,
  overlay,
}: {
  target: SelectedTarget
  paneKey: string
  targetId: string
  overlay: ReactNode
}) {
  if (target.kind === "agent") {
    return (
      <LazyTerminalPane
        key={paneKey}
        kind="agent"
        id={targetId}
        sessionId={target.sessionId}
        overlay={overlay}
      />
    )
  }
  return (
    <LazyTerminalPane
      key={paneKey}
      kind="terminal"
      id={targetId}
      owner={target.owner}
      overlay={overlay}
    />
  )
}

function TerminalSurface({
  target,
  paneKey,
  targetId,
  dormant,
  focusedTab,
  overlay,
}: {
  target: SelectedTarget
  paneKey: string
  targetId: string
  dormant: boolean
  focusedTab: AgentTabView | undefined
  overlay: ReactNode
}) {
  // A dormant tab has no pane to paint over, so the overlay rides the column
  // itself. There are no input rows under a card, which is exactly what makes
  // that safe here and unsafe over a live terminal.
  if (dormant && focusedTab && target.kind === "agent") {
    return (
      <>
        <DormantTabSurface
          sessionId={target.sessionId}
          tabId={focusedTab.id}
          provider={focusedTab.provider}
          lastRunFailed={focusedTab.last_run_failed === true}
          lastRunVerdict={focusedTab.last_run_verdict}
        />
        {overlay}
      </>
    )
  }
  return (
    <ChunkBoundary area="pane" resetKey={paneKey}>
      <Suspense fallback={null}>
        <LiveTerminalPane
          target={target}
          paneKey={paneKey}
          targetId={targetId}
          overlay={overlay}
        />
      </Suspense>
    </ChunkBoundary>
  )
}

// The center pane: the agent's terminal or a companion terminal's, the tab strip
// above it, and the PR banner. Its own module rather than inline in App.tsx so it
// can be mounted without `GlobalOverlays`, which eagerly imports Monaco; it pulls
// the terminal pane in behind `React.lazy`.
export function TerminalArea() {
  const {
    spine,
    bootstrap,
    selectedSessionId,
    selectedTarget,
    theater,
    terminalEpoch,
    startedDormantTabs,
    pendingSlotTab,
    endedInViewTab,
    routeNotFound,
    stackLayouts,
    stackTerminals,
    stackTabs,
    pendingTerminalOrder,
  } = useDux()
  const [prCursors, setPrCursors] = useState<PrCursors>({})
  const stepPr = (sessionId: string, key: PrKeyView) =>
    setPrCursors((current) => ({ ...current, [sessionId]: key }))
  // Adjusted during render rather than in an effect, so no frame draws a
  // cursor whose pull request has already gone.
  const listedCursors = spine ? keepListedCursors(prCursors, spine.sessions) : prCursors
  if (listedCursors !== prCursors) setPrCursors(listedCursors)

  // The URL names an agent or terminal this workspace does not have (a stale bookmark, or
  // Back landing on a deleted agent). Say so rather than showing the idle
  // welcome screen, which would read as "nothing was selected".
  if (routeNotFound) {
    return <RouteNotFoundScreen missing={routeNotFound} />
  }

  // Idle center pane: the duck + logo + a tip, exactly like the TUI's welcome
  // screen. It vanishes the moment a target is selected (the loading state is
  // the terminal pane's readiness spinner, not this).
  if (!selectedTarget) {
    return <Welcome />
  }

  const {
    prs,
    bannerAtBottom,
    targetId,
    paneKey,
    session,
    tabs,
    focusedTab,
    dormant,
  } = terminalAreaModel({
    target: selectedTarget,
    spine,
    bootstrap,
    selectedSessionId,
    terminalEpoch,
    startedDormantTabs,
    pendingSlotTab,
    endedInViewTab,
  })

  // The Suspense fallback is null because TerminalPane shows its own readiness
  // spinner on mount, and ChunkBoundary wraps Suspense rather than sitting inside
  // it so a lazy import that fails after a redeploy is recovered.
  //
  // `overflow-hidden` is load-bearing: a resized terminal keeps its old size
  // until the next-rAF refit, so for one frame it overflows this box. The
  // ResizablePanel's inner wrapper is `overflow: auto`, so unclipped that frame
  // sprouts scrollbars, which shrink the content box, which refits, which
  // toggles them again: a visible jitter loop.
  // An agent, or one of its own terminals, is shown as the agent's stack: the
  // agent on top and its terminal dock below.
  const stackSessionId =
    selectedTarget.kind === "agent"
      ? selectedTarget.sessionId
      : ownerSessionId(selectedTarget.owner)
  const stackSession =
    stackSessionId === null ? undefined : spine?.sessions.find((s) => s.id === stackSessionId)
  const stack =
    stackSession === undefined
      ? null
      : agentStackModel({
          target: selectedTarget,
          session: stackSession,
          terminals: spine?.terminals ?? [],
          stackLayouts,
          stackTerminals,
          stackTabs,
          memory: readStackMemory(stackSession.id),
          startedDormantTabs,
          pendingSlotTab,
          endedInViewTab,
          pendingTerminalOrder,
          alwaysShowTabStrip: bootstrap?.always_show_tab_strip ?? false,
          theater,
        })

  return (
    <div className="flex h-full min-h-0 flex-col">
      {/* The pane's own chrome stack, and the one real loss theater costs: the
        * pull-request band is a status glance and a click target at once. It is
        * one tap away again through the pill's exit. */}
      <TheaterChrome hidden={theater}>
        <PrLane
          sessionId={selectedSessionId}
          prs={prs}
          cursors={prCursors}
          onCursor={stepPr}
          atBottom={bannerAtBottom}
          position="top"
          finishedHidden={bootstrap?.hide_finished_pull_requests ?? false}
        />
        {stack === null ? (
          <AgentTabLane
            target={selectedTarget}
            session={session}
            tabs={tabs}
            bootstrap={bootstrap}
          />
        ) : null}
        {stack === null && selectedTarget.kind === "terminal" ? (
          <TerminalRowLane target={selectedTarget} bootstrap={bootstrap} />
        ) : null}
      </TheaterChrome>
      <div className="relative min-h-0 flex-1 overflow-hidden">
        {stack !== null && stackSession !== undefined ? (
          <AgentStack
            model={stack}
            session={stackSession}
            target={selectedTarget}
            theater={theater}
            maxTabs={bootstrap?.agent_tabs_max}
            terminalEpoch={terminalEpoch}
          />
        ) : (
          <TerminalSurface
            target={selectedTarget}
            paneKey={paneKey}
            targetId={targetId}
            dormant={dormant}
            focusedTab={focusedTab}
            overlay={
              theater ? (
                <TheaterPill target={selectedTarget} session={session} />
              ) : null
            }
          />
        )}
      </div>
      <TheaterChrome hidden={theater}>
        <PrLane
          sessionId={selectedSessionId}
          prs={prs}
          cursors={prCursors}
          onCursor={stepPr}
          atBottom={bannerAtBottom}
          position="bottom"
          finishedHidden={bootstrap?.hide_finished_pull_requests ?? false}
        />
      </TheaterChrome>
    </div>
  )
}
