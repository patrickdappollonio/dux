import { Suspense, type ReactNode } from "react"

import { ClosingTabCard, ClosingTerminalCard } from "@/components/ClosingCard"
import { ChunkBoundary } from "@/components/ChunkBoundary"
import { DormantTabSurface } from "@/components/DormantTabSurface"
import { LazyTerminalStack } from "@/components/LazyTerminalPane"
import type { StackPartSpec } from "@/components/TerminalStack"
import { useAgentRowWatch } from "@/lib/paneCover"
import { cn } from "@/lib/utils"

import type { AgentStackModel } from "./agentStackModel"

// Phone stack showing an agent or its dock terminal; the off-screen part stays
// mounted at full size and clipped so its PTY keeps its grid without reattaching.
export function PhoneAgentStack({
  model,
  terminalEpoch,
  overlay,
}: {
  model: AgentStackModel
  terminalEpoch: number
  overlay: ReactNode
}) {
  const { sessionId, parts: on } = model
  const hasDock = model.activeTerminal !== null
  // When a dock terminal is mounted, one take-over card covers the whole stack
  // and makes both boxes inert; otherwise the agent pane renders its own card.
  const underCard = useAgentRowWatch(sessionId).watched && hasDock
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
  // Only on screen: a card has no connection to keep alive out of sight.
  const card =
    model.closingTab !== undefined && on.agent ? (
      <ClosingTabCard sessionId={sessionId} tab={model.closingTab} />
    ) : model.tab !== undefined && on.agent && model.agentCard !== null ? (
      <DormantTabSurface
        sessionId={sessionId}
        tabId={model.tab.id}
        provider={model.tab.provider}
        lastRunFailed={model.tab.last_run_failed === true}
        lastRunVerdict={model.tab.last_run_verdict}
        conversationTracked={model.tab.conversation_tracked === true}
        startNote={model.tab.start_note ?? null}
      />
    ) : null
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
          // No-op on phone: the single on-screen part already owns typing.
          onChooseTypingTarget={() => {}}
          cardOverStack={hasDock}
          arrange={(rendered) => (
            <div className="relative flex min-h-0 w-full flex-1 flex-col overflow-hidden">
              <PhonePartBox onScreen={on.agent} inert={underCard} testId="stack-agent-box">
                {rendered.agent ?? card}
              </PhonePartBox>
              <PhonePartBox onScreen={on.dock} inert={underCard} testId="stack-dock-box">
                {rendered.dock ?? dockCard}
              </PhonePartBox>
            </div>
          )}
        />
      </Suspense>
    </ChunkBoundary>
  )
}

// Off-screen parts sit at full height below the clipped stack so xterm keeps its size.
function PhonePartBox({
  onScreen,
  inert,
  testId,
  children,
}: {
  onScreen: boolean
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
        "flex w-full flex-col",
        onScreen ? "relative min-h-0 flex-1" : "absolute inset-x-0 top-full h-full",
      )}
    >
      {children}
    </div>
  )
}
