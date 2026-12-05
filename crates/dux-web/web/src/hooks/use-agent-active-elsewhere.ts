import { assertNever } from "@/lib/assertNever"
import type { EditorRoot } from "@/lib/editorRoot"
import { useOpenerVerdict } from "@/lib/openerPage"
import { sessionLabel, workspaceProjectId } from "@/lib/agentWorkspace"
import { foldTerminalRows } from "@/lib/flatTerminals"
import {
  agentRowKey,
  rowBlockFor,
  rowKeyOfTarget,
  terminalRowKeyOf,
  useAgentRowWatch,
  useRowWatch,
  type RowBlock,
} from "@/lib/paneCover"
import {
  partChangeBlock,
  rowDriverLabel,
  sessionActiveElsewhere,
  terminalActiveElsewhere,
  useDux,
  useDuxSelector,
  type DuxState,
} from "@/lib/store"
import { terminalsForOwner } from "@/lib/terminals"
import type { SessionView } from "@/lib/types"

/** Returns why this device cannot modify a row, or null if allowed; a mounted
 * pane's live `rowAnswer` takes precedence over the spine fallback. */
export function agentChangeBlock(
  rowAnswer: RowBlock | null | undefined,
  spineAnswer: () => boolean,
): RowBlock | null {
  if (rowAnswer !== undefined) return rowAnswer
  return spineAnswer() ? "other" : null
}

export function useAgentChangeBlock(
  session: SessionView | null | undefined,
): RowBlock | null {
  const state = useDux()
  const rowAnswer = useAgentRowWatch(session?.id).block
  if (session == null) return null
  return agentChangeBlock(rowAnswer, () => sessionActiveElsewhere(state, session))
}

export function useAgentChangeBlockById(sessionId: string): RowBlock | null {
  const state = useDux()
  const rowAnswer = useAgentRowWatch(sessionId).block
  const session = state.spine?.sessions.find((s) => s.id === sessionId)
  return agentChangeBlock(
    rowAnswer,
    () => session !== undefined && sessionActiveElsewhere(state, session),
  )
}

export function useAgentChangeBlockSelective(
  sessionId: string | null,
): RowBlock | null {
  const rowAnswer = useAgentRowWatch(sessionId).block
  const spineElsewhere = useDuxSelector((state) => agentActiveElsewhere(state, sessionId))
  if (sessionId === null) return null
  return agentChangeBlock(rowAnswer, () => spineElsewhere)
}

/** Returns why this page cannot write under `root`, or null if allowed;
 * standalone editor tabs ask the server whether the spine driver is their opener. */
export function useEditorRootChangeBlock(root: EditorRoot): RowBlock | null {
  const state = useDux()
  const rowAnswer = useRowWatch(rowKeyOfTarget(root)).block
  const block = agentChangeBlock(rowAnswer, () => {
    if (root.kind === "terminal") return terminalActiveElsewhere(state, root.terminalId)
    return agentActiveElsewhere(state, root.sessionId)
  })
  const asOpener = state.standaloneEditor && rowAnswer === undefined && block === "other"
  const verdict = useOpenerVerdict(root, asOpener ? rowDriverInSpine(state, root) : null)
  switch (verdict) {
    case null:
      return block
    case "allowed":
      return null
    case "asking":
      return "pending"
    case "refused":
      return "other"
    default:
      return assertNever(verdict)
  }
}

function rowDriverInSpine(state: DuxState, root: EditorRoot): string | null {
  const terminals = state.spine?.terminals ?? []
  const owners =
    root.kind === "terminal"
      ? [terminals.find((t) => t.id === root.terminalId)?.input_owner]
      : [
          ...(state.spine?.sessions.find((s) => s.id === root.sessionId)?.tabs ?? []).map(
            (tab) => tab.input_owner,
          ),
          ...terminalsForOwner(terminals, { kind: "session", sessionId: root.sessionId })
            .map((t) => t.input_owner),
        ]
  return owners.find((owner) => owner !== undefined && owner !== "") ?? null
}

function agentActiveElsewhere(state: DuxState, sessionId: string | null): boolean {
  const session = state.spine?.sessions.find((s) => s.id === sessionId)
  return session !== undefined && sessionActiveElsewhere(state, session)
}

export function useAgentChangeBlocks(
  sessions: readonly SessionView[],
): Map<string, RowBlock | null> {
  const state = useDux()
  // Re-renders on any pane's change, so every row's answer below stays current.
  useRowWatch(null)
  return new Map(
    sessions.map((session) => [
      session.id,
      agentChangeBlock(rowBlockFor(agentRowKey(session.id)), () =>
        sessionActiveElsewhere(state, session),
      ),
    ]),
  )
}

/** Project agent or terminal driven by another device, with its label if known. */
export interface DrivenElsewhere {
  kind: "agent" | "terminal"
  name: string
  device: string | null
}

export function useProjectDrivenElsewhere(projectId: string | null): DrivenElsewhere[] {
  const state = useDux()
  useRowWatch(null)
  if (projectId === null) return []
  const agents = (state.spine?.sessions ?? [])
    .filter((session) => workspaceProjectId(session.workspace) === projectId)
    .filter(
      (session) =>
        agentChangeBlock(rowBlockFor(agentRowKey(session.id)), () =>
          sessionActiveElsewhere(state, session),
        ) === "other",
    )
    .map((session) => ({
      kind: "agent" as const,
      name: sessionLabel(session),
      device: rowDriverLabel(state, { sessionId: session.id }),
    }))
  // Fold to one entry per terminal row, since ownership applies to the whole row.
  const terminals = foldTerminalRows(state.spine?.terminals ?? [])
    .filter((t) => t.owner.kind === "project" && t.owner.project_id === projectId)
    .map((t) => ({ t, row: terminalRowKeyOf(t.id) }))
    .filter(
      ({ t, row }) =>
        agentChangeBlock(rowBlockFor(row), () => terminalActiveElsewhere(state, t.id)) ===
        "other",
    )
    .map(({ t }) => ({
      kind: "terminal" as const,
      name: t.label,
      device: rowDriverLabel(state, { terminalId: t.id }),
    }))
  return [...agents, ...terminals]
}

export function drivenElsewhereHint(driven: readonly DrivenElsewhere[]): string | null {
  if (driven.length === 0) return null
  if (driven.length > 1) {
    return "Agents or terminals of this project are being driven from another device. Take them over on this device first."
  }
  const [part] = driven
  const who = part.device ?? "Another device"
  return `${who} is driving ${part.kind === "agent" ? "an agent" : "a terminal"} of this project. Take it over on this device first.`
}

export function agentChangeBlockReason(block: RowBlock, device: string | null = null): string {
  return changeBlockReason(block, "agent", device)
}

/** Selectively reads the driving device label for a row, updating on pane changes. */
export function useRowDriverLabel(
  part: { sessionId: string } | { terminalId: string } | null,
): string | null {
  useRowWatch(null)
  const sessionId = part !== null && "sessionId" in part ? part.sessionId : null
  const terminalId = part !== null && "terminalId" in part ? part.terminalId : null
  return useDuxSelector((state) => {
    if (sessionId !== null) return rowDriverLabel(state, { sessionId })
    if (terminalId !== null) return rowDriverLabel(state, { terminalId })
    return null
  })
}

export function changeBlockReason(
  block: RowBlock,
  subject: "agent" | "terminal",
  device: string | null = null,
): string {
  switch (block) {
    case "other":
      return `This ${subject} is active on ${device ?? "another device"}, so actions that modify it are disabled. Take over the ${subject} to use them here.`
    case "nobody":
      return `Nobody is driving this ${subject}, this device included, so actions that modify it are disabled. Take over the ${subject} to use them here.`
    case "reconnecting":
      return `This device is reconnecting to this ${subject}, so actions that modify it are disabled until it hears again who is driving.`
    case "pending":
      return `This device is still connecting to this ${subject}, so actions that modify it are disabled until it knows who is driving.`
  }
}

export function addToTerminalRowBlockHint(block: RowBlock, device: string | null): string {
  switch (block) {
    case "reconnecting":
      return "Reconnecting to this terminal"
    case "pending":
      return "Still connecting to this terminal"
    case "other":
      return `This terminal is active on ${device ?? "another device"}. Take over to add a tab`
    case "nobody":
      return "Take over to add a tab"
  }
}

export function useRowChangeReason(
  part: { sessionId: string } | { terminalId: string } | null,
): string | null {
  useRowWatch(null)
  const sessionId = part !== null && "sessionId" in part ? part.sessionId : null
  const terminalId = part !== null && "terminalId" in part ? part.terminalId : null
  return useDuxSelector((state) => {
    const row = sessionId !== null ? { sessionId } : terminalId !== null ? { terminalId } : null
    if (row === null) return null
    const block = partChangeBlock(state, row)
    if (block === null) return null
    return changeBlockReason(block, "sessionId" in row ? "agent" : "terminal", rowDriverLabel(state, row))
  })
}

export function usePartChangeReason(): (
  part: { sessionId: string } | { terminalId: string },
) => string | null {
  const state = useDux()
  // Re-renders on any pane's change, so every answer below stays current.
  useRowWatch(null)
  return (part) => {
    const block = partChangeBlock(state, part)
    if (block === null) return null
    return changeBlockReason(
      block,
      "sessionId" in part ? "agent" : "terminal",
      rowDriverLabel(state, part),
    )
  }
}

export function editorReadOnlyReason(
  block: RowBlock,
  subject: "agent" | "terminal",
  device: string | null = null,
): string {
  switch (block) {
    case "other":
      return `Read-only: this ${subject} is active on ${device ?? "another device"}, so its files cannot be changed here. Take over the ${subject} to edit them.`
    case "nobody":
      return `Read-only: nobody is driving this ${subject}, this device included, so its files cannot be changed here. Take over the ${subject} to edit them.`
    case "reconnecting":
      return `Read-only while this device reconnects to this ${subject}: its files can be changed again once it hears who is driving.`
    case "pending":
      return `Read-only while this device connects to this ${subject}: its files can be changed once it knows who is driving.`
  }
}

export function startAgentBlockHint(block: RowBlock): string {
  switch (block) {
    case "reconnecting":
      return "Reconnecting to this agent"
    case "pending":
      return "Still connecting to this agent"
    case "other":
    case "nobody":
      return "Take over to start it"
  }
}

export function addToAgentBlockHint(block: RowBlock, device: string | null): string {
  switch (block) {
    case "reconnecting":
      return "Reconnecting to this agent"
    case "pending":
      return "Still connecting to this agent"
    case "other":
      return `This agent is active on ${device ?? "another device"}. Take over to add a tab or a terminal`
    case "nobody":
      return "Take over to add a tab or a terminal"
  }
}
