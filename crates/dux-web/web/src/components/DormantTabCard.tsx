import { ProviderTrackingNote } from "@/components/ProviderTrackingNote"
import { ProviderWarningIcon } from "@/components/ProviderWarningIcon"
import { useSecondTicks } from "@/hooks/use-second-ticks"
import { NotRunningCard } from "@/components/NotRunningCard"
import { startDormantTab } from "@/lib/store"
import { chip, prose, renderProse } from "@/lib/prose"
import { genericEndingSentence, verdictSentenceNow } from "@/lib/tabVerdict"
import type { TabRunVerdict } from "@/lib/types"

// Surface for a dormant tab, gated without opening a PTY socket because
// subscribing would force-launch the provider; only the start button launches it.
export function DormantTabCard({
  sessionId,
  tabId,
  provider,
  lastRunVerdict,
}: {
  sessionId: string
  tabId: string
  provider: string
  lastRunVerdict?: TabRunVerdict | null
}) {
  useSecondTicks(lastRunVerdict != null)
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
        lastRunVerdict
          ? verdictSentenceNow(lastRunVerdict)
          : genericEndingSentence()
      }
      output={lastRunVerdict?.excerpt ?? []}
      details={
        <>
          Starting it picks up this provider&rsquo;s most recent conversation in
          this worktree, unless another tab of the same provider is already running
          or the provider can&rsquo;t resume, in which case it starts fresh. To reach
          an older conversation, use the provider&rsquo;s own history command.
        </>
      }
      note={<ProviderTrackingNote provider={provider} />}
      start={{
        sessionId,
        tabId,
        onStart: () => startDormantTab(sessionId, tabId),
        label: "Start session",
      }}
    />
  )
}
