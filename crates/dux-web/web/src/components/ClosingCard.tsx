import { CircleDashed, OctagonX } from "lucide-react"
import { useId } from "react"

import { ActionButton } from "@/components/ui/action-button"
import { EmptyState } from "@/components/ui/empty"
import { useRowChangeReason } from "@/hooks/use-agent-active-elsewhere"
import { closingCardProse, renderProse } from "@/lib/prose"
import { navigateUp, openForceStopClosing, type ForceStopClosingTarget } from "@/lib/store"

/** What shows in place of a terminal or agent tab a person closed whose
 * program has not exited yet, where a close from elsewhere or a link left the
 * view on it: that it is closing, and Force stop…, never a live screen. */
export function ClosingCard({
  thing,
  target,
  row,
  withBack = false,
}: {
  thing: { kind: "terminal"; label: string } | { kind: "tab"; label: string }
  target: ForceStopClosingTarget
  /** The row whose driver may force-stop it. */
  row: { sessionId: string } | { terminalId: string }
  /** Where the card is the whole screen, as a link leaves it: a way back up. */
  withBack?: boolean
}) {
  const reason = useRowChangeReason(row)
  const reasonId = useId()
  return (
    <EmptyState
      size="page"
      icon={<CircleDashed />}
      title={renderProse(closingCardProse(thing))}
      actions={
        <>
          <ActionButton
            purpose="standard"
            icon={OctagonX}
            disabled={reason !== null}
            aria-describedby={reason !== null ? reasonId : undefined}
            onClick={() => openForceStopClosing(target)}
          >
            Force stop…
          </ActionButton>
          {withBack ? (
            <ActionButton purpose="standard" onClick={() => navigateUp()}>
              Back to agents
            </ActionButton>
          ) : null}
          {/* Inline because a disabled button and a touch screen have no hover hint. */}
          {reason !== null ? (
            <p id={reasonId} className="w-full text-center text-sm text-muted-foreground">
              {reason}
            </p>
          ) : null}
        </>
      }
    />
  )
}

/** The card of agent `sessionId`'s closing tab, in the agent's part. */
export function ClosingTabCard({
  sessionId,
  tab,
}: {
  sessionId: string
  tab: { id: string; label: string }
}) {
  return (
    <ClosingCard
      thing={{ kind: "tab", label: tab.label }}
      target={{ kind: "tab", sessionId, tabId: tab.id }}
      row={{ sessionId }}
    />
  )
}
