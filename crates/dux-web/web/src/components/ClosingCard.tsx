import { CircleDashed, OctagonX } from "lucide-react"
import { useId, type ReactNode } from "react"

import { ActionButton } from "@/components/ui/action-button"
import { EmptyState } from "@/components/ui/empty"
import { useRowChangeReason } from "@/hooks/use-agent-active-elsewhere"
import { closingCardProse, renderProse } from "@/lib/prose"
import { openForceStopClosing, type ForceStopClosingTarget } from "@/lib/store"

/** What shows in the pane of a terminal or agent tab a person closed whose
 * program has not exited yet, when it is the one on screen: that it is
 * closing, and Force stop…, never a live screen. */
function ClosingCard({
  thing,
  target,
  row,
}: {
  thing: { kind: "terminal"; label: string } | { kind: "tab"; label: string }
  target: ForceStopClosingTarget
  /** The row whose driver may force-stop it. */
  row: { sessionId: string } | { terminalId: string }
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

/** The card of closing terminal `terminal`, in its pane: an agent's dock part,
 * or its row's pane. A row's pane has no terminal to float the theater pill
 * over, so it hands the pill in as `overlay`, which floats over the card as it
 * would over the terminal. */
export function ClosingTerminalCard({
  terminal,
  row,
  overlay = null,
}: {
  terminal: { id: string; label: string }
  row: { sessionId: string } | { terminalId: string }
  overlay?: ReactNode
}) {
  const card = (
    <ClosingCard
      thing={{ kind: "terminal", label: terminal.label }}
      target={{ kind: "terminal", terminalId: terminal.id }}
      row={row}
    />
  )
  if (overlay === null) return card
  return (
    <div className="relative h-full min-h-0">
      {card}
      <div
        data-testid="pane-overlay-layer"
        className="pointer-events-none absolute inset-0 z-30 *:pointer-events-auto"
      >
        {overlay}
      </div>
    </div>
  )
}
