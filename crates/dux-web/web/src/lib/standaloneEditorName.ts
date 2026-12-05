// Formats the editor header name from the same session/terminal facts the sidebar row uses.

import { chip, prose, type Prose } from "./prose"
import { matchWireOwner, ownerRefFromWire } from "./terminalOwner"
import { sessionLabel } from "./agentWorkspace"
import { terminalsForOwner, terminalTitle } from "./terminals"
import type { EditorRoot } from "./editorRoot"
import type { Spine } from "./workspaceApi"

export interface StandaloneEditorName {
  glyph: "agent" | "terminal"
  name: string
  // Terminal's owner label or spawn directory; null for agents.
  detail: string | null
}

export function standaloneEditorName(
  root: EditorRoot | null,
  spine: Spine | null,
): StandaloneEditorName {
  if (root === null) return { glyph: "agent", name: "", detail: null }
  if (root.kind === "agent") {
    const session = spine?.sessions.find((s) => s.id === root.sessionId)
    return {
      glyph: "agent",
      name: session ? sessionLabel(session) : root.sessionId,
      detail: null,
    }
  }
  const terminal = spine?.terminals.find((t) => t.id === root.terminalId)
  if (!terminal) {
    return { glyph: "terminal", name: root.terminalId, detail: null }
  }
  const siblings = terminalsForOwner(spine?.terminals ?? [], ownerRefFromWire(terminal.owner))
  const detail = matchWireOwner<string | null>(terminal.owner, {
    session: (owner) => {
      const session = spine?.sessions.find((s) => s.id === owner.session_id)
      return session ? sessionLabel(session) : owner.session_id
    },
    project: (owner) => {
      const project = spine?.projects.find((p) => p.id === owner.project_id)
      return project ? project.name : owner.project_id
    },
    standalone: (owner) => owner.cwd_label,
  })
  return {
    glyph: "terminal",
    name: terminalTitle(terminal, siblings),
    detail,
  }
}

export function editorTitleProse(named: StandaloneEditorName): Prose {
  return named.detail === null
    ? prose`Editor for ${chip(named.name)}`
    : prose`Editor for ${chip(named.name)} in ${chip(named.detail)}`
}
