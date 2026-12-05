// Mirrors `dux_core::project_order::order_projects_by_recency` (kept in step manually).

import { workspaceProjectId } from "@/lib/agentWorkspace"
import type { ProjectView, SessionView } from "@/lib/types"

// Empty `created_at` means the project has no store row yet.
function instant(timestamp: string | undefined): number | null {
  if (!timestamp) return null
  const ms = Date.parse(timestamp)
  return Number.isNaN(ms) ? null : ms
}

function newestAgentPerProject(sessions: SessionView[]): Map<string, number> {
  const newest = new Map<string, number>()
  for (const session of sessions) {
    const projectId = workspaceProjectId(session.workspace)
    if (!projectId) continue
    const ms = instant(session.created_at)
    if (ms === null) continue
    const current = newest.get(projectId)
    if (current === undefined || ms > current) newest.set(projectId, ms)
  }
  return newest
}

/** Orders projects newest-touched first (later of project creation or newest agent); undated projects sort last. */
export function orderProjectsByRecency(
  projects: ProjectView[],
  sessions: SessionView[],
): ProjectView[] {
  const newest = newestAgentPerProject(sessions)
  const lastTouched = new Map<string, number | null>()
  for (const project of projects) {
    const added = instant(project.created_at)
    const agent = newest.get(project.id) ?? null
    if (added === null && agent === null) lastTouched.set(project.id, null)
    else lastTouched.set(project.id, Math.max(added ?? -Infinity, agent ?? -Infinity))
  }
  return [...projects].sort((a, b) => {
    const left = lastTouched.get(a.id) ?? null
    const right = lastTouched.get(b.id) ?? null
    if (left === right) return 0
    if (left === null) return 1
    if (right === null) return -1
    return right - left
  })
}

/** Orders `projects` by `frozenIds` (skipping missing ids), appending unseen items in incoming order. */
export function applyFrozenOrder<T extends { id: string }>(
  frozenIds: string[],
  projects: T[],
): T[] {
  const byId = new Map(projects.map((project) => [project.id, project]))
  const frozen = new Set(frozenIds)
  const ordered: T[] = []
  for (const id of frozenIds) {
    const project = byId.get(id)
    if (project) ordered.push(project)
  }
  for (const project of projects) {
    if (!frozen.has(project.id)) ordered.push(project)
  }
  return ordered
}

/** Counts managed agents per project id (including orphaned project ids; excludes standalone agents). */
export function projectAgentCounts(sessions: SessionView[]): Map<string, number> {
  const counts = new Map<string, number>()
  for (const session of sessions) {
    const projectId = workspaceProjectId(session.workspace)
    if (!projectId) continue
    counts.set(projectId, (counts.get(projectId) ?? 0) + 1)
  }
  return counts
}
