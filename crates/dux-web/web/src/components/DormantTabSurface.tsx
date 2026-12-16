import { ProviderTrackingNote } from "@/components/ProviderTrackingNote"
import { ProviderWarningIcon } from "@/components/ProviderWarningIcon"
import { DormantTabCard } from "@/components/DormantTabCard"
import { NotRunningCard } from "@/components/NotRunningCard"
import { Welcome } from "@/components/Welcome"
import { startDormantTab } from "@/lib/store"
import { chip, prose, renderProse, type Prose } from "@/lib/prose"
import type { TabRunVerdict } from "@/lib/types"

export function DormantTabSurface({
  sessionId,
  tabId,
  provider,
  lastRunFailed,
  lastRunVerdict,
  conversationTracked = false,
  startNote = null,
}: {
  sessionId: string
  tabId: string
  provider: string
  lastRunFailed?: boolean
  lastRunVerdict?: TabRunVerdict | null
  /** Whether dux keeps this tab's own conversation. */
  conversationTracked?: boolean
  /** What starting it does instead of continuing, when a folder neighbour is why. */
  startNote?: Prose | null
}) {
  if (lastRunFailed) {
    return (
      <DormantTabCard
        sessionId={sessionId}
        tabId={tabId}
        provider={provider}
        lastRunVerdict={lastRunVerdict}
        conversationTracked={conversationTracked}
        startNote={startNote}
      />
    )
  }
  return (
    <Welcome
      action={
        // The idle screen's logo is the card's icon, so the card draws none.
        <div className="mt-6">
          <NotRunningCard
            icon="none"
            title={
              <>
                {renderProse(prose`This ${chip(provider)} tab isn’t running.`)}{" "}
                <ProviderWarningIcon provider={provider} />
              </>
            }
            details={
              startNote ? (
                renderProse(startNote)
              ) : conversationTracked ? (
                <>Starting it reopens this tab&rsquo;s conversation.</>
              ) : (
                <>
                  Starting it picks up this provider&rsquo;s most recent
                  conversation in this worktree, unless another tab of the same
                  provider is already running.
                </>
              )
            }
            note={<ProviderTrackingNote provider={provider} />}
            start={{
              sessionId,
              tabId,
              onStart: () => startDormantTab(sessionId, tabId),
              label: "Start session",
            }}
          />
        </div>
      }
    />
  )
}
