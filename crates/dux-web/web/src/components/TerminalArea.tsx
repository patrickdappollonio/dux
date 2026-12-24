import { Suspense, useState, type ReactNode } from "react"

import { RouteNotFoundScreen } from "@/components/RouteNotFoundScreen"
import { AgentStack } from "@/components/AgentStack"
import { AgentTabsStrip } from "@/components/AgentTabsStrip"
import { ChunkBoundary } from "@/components/ChunkBoundary"
import { ClosingTerminalCard } from "@/components/ClosingCard"
import { DormantTabSurface } from "@/components/DormantTabSurface"
import { LazyTerminalPane } from "@/components/LazyTerminalPane"
import { PrBanner } from "@/components/PrBanner"
import { TheaterChrome } from "@/components/TheaterChrome"
import { TheaterPill } from "@/components/TheaterPill"
import { TerminalRowStrip } from "@/components/TerminalRowStrip"
import { useTerminalRow } from "@/hooks/use-terminal-row"
import { Welcome } from "@/components/Welcome"
import { shouldShowTabStrip } from "@/lib/agentTabs"
import { closingTerminalOf } from "@/lib/closing"
import { prHasKey, sessionPrs } from "@/lib/pr"
import {
  openPullRequests,
  refreshPullRequests,
  toggleHideFinishedPullRequests,
  useDux,
} from "@/lib/store"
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
      onRefresh={() => refreshPullRequests(sessionId)}
      position={position}
    />
  )
}

// Per-session PR banner selection, ephemeral to this browser tab.
type PrCursors = Readonly<Record<string, PrKeyView>>

// Drop cursors for departed PRs so a PR returning later does not jump the
// banner back; returns the input reference unchanged when all still exist.
function keepListedCursors(cursors: PrCursors, sessions: readonly SessionView[]): PrCursors {
  const kept = Object.entries(cursors).filter(([sessionId, key]) => {
    const session = sessions.find((s) => s.id === sessionId)
    return (
      session !== undefined &&
      sessionPrs(session).some((pr) => prHasKey(pr, key))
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
      closing={row.closing}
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
  // Dormant tabs have no pane to clamp `overlay` to, and no input rows under
  // the card, so rendering `overlay` beside the card is safe here.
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
    // Null fallback because `TerminalPane` renders its own readiness spinner;
    // `ChunkBoundary` wraps `Suspense` to recover failed lazy imports after redeploy.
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

// Center workspace pane: PR banner, tab/row strip, and active agent stack or terminal.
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

  if (routeNotFound) {
    return <RouteNotFoundScreen missing={routeNotFound} />
  }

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

  const stackSessionId =
    selectedTarget.kind === "agent"
      ? selectedTarget.sessionId
      : ownerSessionId(selectedTarget.owner)
  const stackSession =
    stackSessionId === null ? undefined : spine?.sessions.find((s) => s.id === stackSessionId)
  // A row's tab a person closed shows its card in the row's pane, never a screen.
  const closingTerminal =
    selectedTarget.kind === "terminal"
      ? closingTerminalOf(spine, selectedTarget.terminalId)
      : undefined
  const stack =
    stackSession === undefined
      ? null
      : agentStackModel({
          target: selectedTarget,
          session: stackSession,
          terminals: spine?.terminals ?? [],
          closingTerminals: spine?.closing_terminals,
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
      {/* Clip transient one-frame overflow before rAF terminal refit so
          ResizablePanel's `overflow: auto` wrapper does not jitter scrollbars. */}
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
        ) : closingTerminal !== undefined ? (
          <ClosingTerminalCard
            terminal={closingTerminal}
            row={{ terminalId: closingTerminal.id }}
            overlay={
              theater ? (
                <TheaterPill target={selectedTarget} session={session} />
              ) : null
            }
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
