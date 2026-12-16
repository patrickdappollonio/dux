import { ProviderTrackingNote } from "@/components/ProviderTrackingNote"
import { ProviderWarningIcon } from "@/components/ProviderWarningIcon"
import { useSecondTicks } from "@/hooks/use-second-ticks"
import { NotRunningCard } from "@/components/NotRunningCard"
import { selectTab, startDormantTab, startNewConversation } from "@/lib/store"
import { chip, prose, renderProse, type Prose } from "@/lib/prose"
import {
  genericEndingSentence,
  offersNewConversation,
  renderVerdictNow,
} from "@/lib/tabVerdict"
import type { TabRunVerdict } from "@/lib/types"

// Surface for a dormant tab, gated without opening a PTY socket because
// subscribing would force-launch the provider; only the start button launches it.
export function DormantTabCard({
  sessionId,
  tabId,
  provider,
  lastRunVerdict,
  conversationTracked = false,
  startNote = null,
}: {
  sessionId: string
  tabId: string
  provider: string
  lastRunVerdict?: TabRunVerdict | null
  /** Whether dux keeps this tab's own conversation. */
  conversationTracked?: boolean
  /** What starting it does instead of continuing, when a folder neighbour is why. */
  startNote?: Prose | null
}) {
  useSecondTicks(lastRunVerdict != null)
  const offersNew = offersNewConversation(lastRunVerdict)
  const blocked = lastRunVerdict?.ending === "conversation_blocked" ? lastRunVerdict.blocked : null
  return (
    <NotRunningCard
      icon="large"
      title={
        <>
          {renderProse(prose`This ${chip(provider)} tab isn’t running.`)}{" "}
          <ProviderWarningIcon provider={provider} />
        </>
      }
      subtitle={
        lastRunVerdict ? renderVerdictNow(lastRunVerdict) : genericEndingSentence()
      }
      output={lastRunVerdict?.excerpt ?? []}
      details={
        startNote ? (
          renderProse(startNote)
        ) : conversationTracked ? (
          <>Starting it reopens this tab&rsquo;s conversation.</>
        ) : (
          <>
            Starting it picks up this provider&rsquo;s most recent conversation in
            this worktree, unless another tab of the same provider is already running
            or the provider can&rsquo;t resume, in which case it starts fresh. To reach
            an older conversation, use the provider&rsquo;s own history command.
          </>
        )
      }
      note={<ProviderTrackingNote provider={provider} />}
      start={{
        sessionId,
        tabId,
        onStart: () => startDormantTab(sessionId, tabId),
        label: offersNew ? "Try again" : "Start session",
      }}
      also={
        offersNew
          ? {
              onPress: () => startNewConversation(sessionId, tabId),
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
