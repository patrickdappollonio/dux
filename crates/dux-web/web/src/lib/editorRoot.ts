// Tagged root for the code editor, pinned at spawn (never tracks a shell's `cd`,
// which would invalidate open buffers, drafts, and bookmarkable URLs).

import { assertNever } from "./assertNever"
import { matchOwner, type TerminalOwnerRef } from "./terminalOwner"

// Matches the terminal branch of SelectedTarget so callers pass it directly.
export interface TerminalTarget {
  kind: "terminal"
  terminalId: string
  owner: TerminalOwnerRef
}

export type EditorRoot = { kind: "agent"; sessionId: string } | TerminalTarget

export function agentRoot(sessionId: string): EditorRoot {
  return { kind: "agent", sessionId }
}

// Session-owned terminals share their agent's worktree and git surface, so they normalize to an agent root.
export function editorRootForTarget(target: EditorRoot): EditorRoot {
  if (target.kind === "agent") return agentRoot(target.sessionId)
  return matchOwner<EditorRoot>(target.owner, {
    session: (owner) => agentRoot(owner.sessionId),
    project: () => target,
    standalone: () => target,
  })
}

// The string key for `editorTabs`, the draft cache and React keys. Namespaced
// because agent and terminal ids come from different counters and may collide.
export function rootKey(root: EditorRoot): string {
  switch (root.kind) {
    case "agent":
      return `agent:${root.sessionId}`
    case "terminal":
      return `terminal:${root.terminalId}`
    default:
      return assertNever(root)
  }
}

// The API prefix every editor file route hangs off. Each root is served from
// the namespace that owns it, and the server refuses any other one.
export function rootApiBase(root: EditorRoot): string {
  switch (root.kind) {
    case "agent":
      return sessionApiBase(root.sessionId)
    case "terminal":
      return matchOwner(root.owner, {
        // Normalized away by editorRootForTarget, but still maps to the agent's route if called directly.
        session: (owner) => sessionApiBase(owner.sessionId),
        project: (owner) =>
          `/api/v1/projects/${encodeURIComponent(owner.projectId)}/terminals/${encodeURIComponent(root.terminalId)}`,
        standalone: () => `/api/v1/terminals/${encodeURIComponent(root.terminalId)}`,
      })
    default:
      return assertNever(root)
  }
}

function sessionApiBase(sessionId: string): string {
  return `/api/v1/sessions/${encodeURIComponent(sessionId)}`
}

// The pty id a file dropped on this editor's tree is uploaded through: the
// upload route is keyed by pty, resolving agent and terminal ids alike.
export function rootPtyId(root: EditorRoot): string {
  switch (root.kind) {
    case "agent":
      return root.sessionId
    case "terminal":
      return root.terminalId
    default:
      return assertNever(root)
  }
}

// Terminal roots return null: they have no git changes pane, diff mode, or change broadcast.
export function rootSessionId(root: EditorRoot): string | null {
  switch (root.kind) {
    case "agent":
      return root.sessionId
    case "terminal":
      return null
    default:
      return assertNever(root)
  }
}

// Only agent roots have a diff route; terminal roots may not be in a git repository.
export function rootHasDiff(root: EditorRoot): boolean {
  return rootSessionId(root) !== null
}

export function sameRoot(a: EditorRoot | null, b: EditorRoot | null): boolean {
  if (a === null || b === null) return a === b
  return rootKey(a) === rootKey(b)
}
