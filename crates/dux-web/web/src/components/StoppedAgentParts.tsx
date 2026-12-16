import { ProviderTrackingNote } from "@/components/ProviderTrackingNote"
import { ProviderWarningIcon } from "@/components/ProviderWarningIcon"
import { NotRunningCard, RunOutput } from "@/components/NotRunningCard"
import { StartAgentButton } from "@/components/StartAgentButton"
import { ActionButton } from "@/components/ui/action-button"
import {
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@/components/ui/popover"
import { useSecondTicks } from "@/hooks/use-second-ticks"
import { selectTab, startNewConversation, startStoppedAgent } from "@/lib/store"
import { chip, prose, renderProse } from "@/lib/prose"
import { offersNewConversation, renderVerdictNow } from "@/lib/tabVerdict"
import type { AgentTabView } from "@/lib/types"

/** Top band replacing a stopped agent's tab strip, showing its last failure
 * and an optional Start control when no short card carries one. */
export function StoppedAgentBand({
  sessionId,
  slotTab,
  withStart,
}: {
  sessionId: string
  slotTab: AgentTabView | undefined
  withStart: boolean
}) {
  const verdict = slotTab?.last_run_failed ? slotTab.last_run_verdict : null
  useSecondTicks(verdict != null)
  const excerpt = verdict?.excerpt ?? []
  return (
    <div
      data-testid="stopped-agent-band"
      className="flex min-h-9 pointer-coarse:min-h-11 shrink-0 items-center gap-3 border-b bg-muted/30 px-3 py-1 text-sm"
    >
      <p className="min-w-0 flex-1 truncate">
        {slotTab ? (
          <>
            {renderProse(prose`${chip(slotTab.provider)} isn’t running.`)}{" "}
            <ProviderWarningIcon provider={slotTab.provider} />
          </>
        ) : (
          "The agent isn’t running."
        )}
        {verdict ? (
          <span className="text-muted-foreground"> {renderVerdictNow(verdict)}</span>
        ) : null}
      </p>
      {excerpt.length > 0 ? (
        <Popover>
          {/* Its press area overhangs as Start's does: above and below it lies only
            * the band's own padding, clear of the dock divider. */}
          <PopoverTrigger
            render={
              <ActionButton purpose="standard" size="sm" touch="overhang">
                Last output
              </ActionButton>
            }
          />
          <PopoverContent align="end" className="w-[min(36rem,90vw)]">
            <RunOutput lines={excerpt} where="popover" />
          </PopoverContent>
        </Popover>
      ) : null}
      {withStart && slotTab ? (
        <StartAgentButton
          sessionId={sessionId}
          tabId={slotTab.id}
          reason="hint"
          place="band"
          label="Start the agent"
          onStart={() => startStoppedAgent(sessionId, slotTab.id)}
        >
          Start
        </StartAgentButton>
      ) : null}
    </div>
  )
}

/** Compact stopped-agent card shown beside a running terminal dock. The band
 * above it says how the last run ended; the card offers what the full card does. */
export function StoppedAgentShortCard({
  sessionId,
  tab,
}: {
  sessionId: string
  tab: AgentTabView
}) {
  const verdict = tab.last_run_failed ? tab.last_run_verdict : null
  const offersNew = offersNewConversation(verdict)
  const blocked = verdict?.ending === "conversation_blocked" ? verdict.blocked : null
  return (
    <NotRunningCard
      testId="stopped-agent-short-card"
      icon="small"
      title={
        <>
          {renderProse(prose`${chip(tab.provider)} isn’t running.`)}{" "}
          <ProviderWarningIcon provider={tab.provider} />
        </>
      }
      details={
        tab.start_note
          ? renderProse(tab.start_note)
          : tab.conversation_tracked === true
            ? "Starting it reopens its conversation."
            : "Start picks up its last conversation."
      }
      note={<ProviderTrackingNote provider={tab.provider} />}
      start={{
        sessionId,
        tabId: tab.id,
        onStart: () => startStoppedAgent(sessionId, tab.id),
        label: offersNew ? "Try again" : "Start",
      }}
      also={
        offersNew
          ? {
              onPress: () => startNewConversation(sessionId, tab.id),
              label: "Start a new conversation",
            }
          : undefined
      }
      goTo={
        blocked
          ? {
              onPress: () => selectTab(blocked.session_id, blocked.tab_id),
              label: "Go to that tab",
            }
          : undefined
      }
    />
  )
}
