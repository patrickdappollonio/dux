import { SearchX, SquareTerminal } from "lucide-react"
import { useId } from "react"

import { AgentNotFound } from "@/components/AgentNotFound"
import { ClosingCard } from "@/components/ClosingCard"
import { closingTerminalOf } from "@/lib/closing"
import { ActionButton } from "@/components/ui/action-button"
import { EmptyState } from "@/components/ui/empty"
import { InlineCode } from "@/components/ui/inline-code"
import {
  addToAgentBlockHint,
  useAgentChangeBlock,
  useRowDriverLabel,
} from "@/hooks/use-agent-active-elsewhere"
import { usePendingPress } from "@/hooks/use-pending-press"
import { assertNever } from "@/lib/assertNever"
import {
  createProjectTerminal,
  createStandaloneTerminal,
  createTerminal,
  navigateUp,
  useDux,
  type RouteNotFound,
} from "@/lib/store"
import { matchOwner, type TerminalOwnerRef } from "@/lib/terminalOwner"

export function RouteNotFoundScreen({ missing }: { missing: RouteNotFound }) {
  switch (missing.kind) {
    case "agent":
      return <AgentNotFound sessionId={missing.sessionId} />
    case "terminal":
      return <TerminalMissing terminalId={missing.terminalId} owner={missing.owner} />
    default:
      return assertNever(missing)
  }
}

// A terminal closed from elsewhere, or named by a link, whose shell has not
// exited yet shows its closing card until it has.
function TerminalMissing({
  terminalId,
  owner,
}: {
  terminalId: string
  owner: TerminalOwnerRef
}) {
  const closing = closingTerminalOf(useDux().spine, terminalId)
  if (closing === undefined) return <TerminalNotFound terminalId={terminalId} owner={owner} />
  return (
    <ClosingCard
      thing={{ kind: "terminal", label: closing.label }}
      target={{ kind: "terminal", terminalId }}
      row={owner.kind === "session" ? { sessionId: owner.sessionId } : { terminalId }}
      withBack
    />
  )
}

function TerminalNotFound({
  terminalId,
  owner,
}: {
  terminalId: string
  owner: TerminalOwnerRef
}) {
  const { spine } = useDux()
  const newTerminal = ownerExists(owner, spine) ? newTerminalFor(owner) : null
  // Session-owned terminals join the agent's row, so creation waits while another device drives it.
  const agent =
    owner.kind === "session"
      ? spine?.sessions.find((s) => s.id === owner.sessionId)
      : undefined
  const block = useAgentChangeBlock(agent)
  const device = useRowDriverLabel(agent === undefined ? null : { sessionId: agent.id })
  const blocked = block !== null
  const reasonId = useId()
  const { pending, press } = usePendingPress(`${terminalId} ${ownerPressKey(owner)}`)
  return (
    <EmptyState
      size="page"
      icon={<SearchX />}
      title="Terminal not found"
      description={
        <>
          This link points at a terminal that is no longer running, probably
          because it was closed or its shell exited. Its id was{" "}
          <InlineCode>{terminalId}</InlineCode>
          .
        </>
      }
      actions={
        <>
          {/* Filled: opening a replacement terminal is this screen's primary action. */}
          {newTerminal !== null ? (
            <ActionButton
              purpose="primary"
              icon={SquareTerminal}
              disabled={blocked}
              loading={pending}
              aria-describedby={blocked ? reasonId : undefined}
              onClick={() => press(newTerminal)}
            >
              {owner.kind === "session" ? "New terminal tab" : "New terminal"}
            </ActionButton>
          ) : null}
          <ActionButton purpose="standard" onClick={() => navigateUp()}>
            Back to agents
          </ActionButton>
          {/* Rendered inline because disabled buttons and touch screens have no hover hint. */}
          {newTerminal !== null && block !== null ? (
            <p id={reasonId} className="w-full text-center text-sm text-muted-foreground">
              {addToAgentBlockHint(block, device)}
            </p>
          ) : null}
        </>
      }
    />
  )
}

function ownerExists(
  owner: TerminalOwnerRef,
  spine: { sessions: { id: string }[]; projects: { id: string }[] } | null,
): boolean {
  return matchOwner(owner, {
    session: ({ sessionId }) => spine?.sessions.some((s) => s.id === sessionId) === true,
    project: ({ projectId }) => spine?.projects.some((p) => p.id === projectId) === true,
    standalone: () => true,
  })
}

function ownerPressKey(owner: TerminalOwnerRef): string {
  return matchOwner(owner, {
    session: ({ sessionId }) => `session:${sessionId}`,
    project: ({ projectId }) => `project:${projectId}`,
    standalone: () => "standalone",
  })
}

function newTerminalFor(owner: TerminalOwnerRef): () => Promise<void> {
  return matchOwner<() => Promise<void>>(owner, {
    session: ({ sessionId }) => () => createTerminal(sessionId),
    project: ({ projectId }) => () => createProjectTerminal(projectId),
    standalone: () => () => createStandaloneTerminal(),
  })
}
