import {
  agentHeaderChips,
  directoryChip,
  focusedTerminalChip,
  type AgentChipsInput,
  type HeaderChip,
} from "@/lib/headerSubject"
import type { PaneMenuSubject } from "@/components/PaneMenu"
import type { TerminalTarget } from "@/lib/editorRoot"
import type { DuxState, SelectedTarget } from "@/lib/store"
import { matchOwner, ownerSessionId } from "@/lib/terminalOwner"
import { terminalsForOwner, terminalTitle } from "@/lib/terminals"
import type { AgentTabView, SessionView, TerminalView } from "@/lib/types"
import {
  projectWorktree,
  sessionLabel,
  workspaceLocation,
} from "@/lib/agentWorkspace"

// Chooses the desktop pane header's subject; chip shapes and wording live in
// `lib/headerSubject.ts`.

type Spine = DuxState["spine"]

function agentFacts(
  spine: Spine,
  agent: SessionView,
  provider: string | undefined,
  terminalCount: number,
): AgentChipsInput {
  const location = workspaceLocation(agent.workspace)
  const owningProject =
    location.kind === "project"
      ? spine?.projects.find((p) => p.id === location.projectId)
      : undefined
  const worktree = projectWorktree(agent.workspace)
  return {
    name: sessionLabel(agent),
    provider: provider ?? agent.provider,
    projectName: owningProject?.name,
    folderLabel: location.kind === "folder" ? location.label : undefined,
    branchName: worktree?.branch_name ?? null,
    initialBranch: worktree?.initial_branch ?? null,
    terminalCount,
  }
}

function terminalOwnerContext(
  spine: Spine,
  focused: TerminalTarget,
): { chips: HeaderChip[]; siblings: TerminalView[] } {
  const allTerminals = spine?.terminals ?? []
  return matchOwner<{ chips: HeaderChip[]; siblings: TerminalView[] }>(
    focused.owner,
    {
      // Unreachable: session-owned terminals render under their agent's header row.
      session: () => ({ chips: [], siblings: [] }),
      project: (owner) => {
        const owningProject = spine?.projects.find(
          (p) => p.id === owner.projectId,
        )
        return {
          chips: owningProject
            ? [
                {
                  kind: "project" as const,
                  label: "Project",
                  value: owningProject.name,
                },
              ]
            : [],
          siblings: terminalsForOwner(allTerminals, owner),
        }
      },
      // Client-side standalone refs carry no directory label, so read `cwd_label`
      // off the terminal's wire owner.
      standalone: (owner) => {
        const siblings = terminalsForOwner(allTerminals, owner)
        const self = siblings.find((t) => t.id === focused.terminalId)
        const cwd =
          self?.owner.kind === "standalone" ? self.owner.cwd_label : null
        return { chips: cwd ? [directoryChip(cwd)] : [], siblings }
      },
    },
  )
}

// Splices the focused terminal's chip before `assistant` to match `headerSubject.ts` order.
function terminalChips(spine: Spine, focused: TerminalTarget): HeaderChip[] {
  const { chips, siblings } = terminalOwnerContext(spine, focused)
  const terminal = siblings.find((t) => t.id === focused.terminalId)
  if (!terminal) return []
  const self = focusedTerminalChip(
    terminalTitle(terminal, siblings),
    siblings.length,
  )
  return [
    ...chips.filter((c) => c.kind !== "assistant"),
    self,
    ...chips.filter((c) => c.kind === "assistant"),
  ]
}

/** The tab the header's assistant chip names: the one the selection points at, else the one on screen. */
export function insetHeaderShownTab(
  session: SessionView,
  selectedTarget: SelectedTarget | null,
  shownTabId?: string,
): AgentTabView | undefined {
  const tabOnTop = selectedTarget?.kind === "agent" ? selectedTarget.tabId : shownTabId
  return session.tabs.find((t) => t.id === tabOnTop)
}

/** Chips for the selected list row (a session terminal still shows its agent).
 * `shownTabId` supplies the visible tab while the dock has focus; `terminalsHidden` omits the terminal count for non-drivers. */
export function insetHeaderChips(
  spine: Spine,
  session: SessionView | undefined,
  selectedTarget: SelectedTarget | null,
  shownTabId?: string,
  terminalsHidden = false,
): HeaderChip[] {
  if (selectedTarget?.kind === "terminal" && selectedTarget.owner.kind !== "session") {
    return terminalChips(spine, selectedTarget)
  }
  if (selectedTarget?.kind === "terminal") {
    const ownTerminal = spine?.terminals.some((t) => t.id === selectedTarget.terminalId)
    if (!ownTerminal || session?.id !== ownerSessionId(selectedTarget.owner)) return []
  }
  if (!session) return []
  // Extra tabs can run a different provider than `session.provider`.
  const focusedTabProvider = insetHeaderShownTab(session, selectedTarget, shownTabId)?.provider
  const sessionTerminals = terminalsForOwner(spine?.terminals ?? [], {
    kind: "session",
    sessionId: session.id,
  })
  return agentHeaderChips(
    agentFacts(
      spine,
      session,
      focusedTabProvider,
      terminalsHidden ? 0 : sessionTerminals.length,
    ),
  )
}

/** Pane menu subject for `selectedTarget` (session-owned terminals use their agent).
 * Reads `selectedTarget` rather than `session`, which can still hold a prior agent. */
export function insetHeaderPaneSubject(
  spine: Spine,
  session: SessionView | undefined,
  selectedTarget: SelectedTarget | null,
): PaneMenuSubject | null {
  if (selectedTarget?.kind !== "terminal") {
    return session ? { kind: "agent", session } : null
  }
  const ownTerminal: PaneMenuSubject = {
    kind: "terminal",
    terminalId: selectedTarget.terminalId,
    owner: selectedTarget.owner,
  }
  return matchOwner<PaneMenuSubject>(selectedTarget.owner, {
    session: (owner) => {
      const agent = spine?.sessions.find((s) => s.id === owner.sessionId)
      return agent ? { kind: "agent", session: agent } : ownTerminal
    },
    project: () => ownTerminal,
    standalone: () => ownTerminal,
  })
}
