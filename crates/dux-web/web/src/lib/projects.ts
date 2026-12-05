import type { ProjectView, SessionView, SidebarModel } from "@/lib/types"
import { workspaceProjectId } from "@/lib/agentWorkspace"

/** What the app says about a project whose folder is gone from the disk: the Projects list's warning,
 * and the reason beneath the project menu's items that need the folder. */
export const PROJECT_FOLDER_MISSING = "Folder missing"

export interface PartitionedProjects {
  grouped: Map<string, SessionView[]>
  /** Project ids with agents, plus orphaned project ids appended so no session is dropped. */
  withAgents: string[]
  withoutAgents: string[]
  /** Display-order real project ids for drag-reorder (excludes orphans, which the server rejects). */
  realOrder: string[]
  projectName: (id: string) => string
}

// Projects `dux_core::sidebar` grouping while preserving the caller's `projects`/`sessions`
// order for optimistic drag-reorders not yet confirmed by the server.
export function partitionProjects(
  sidebar: SidebarModel | undefined,
  projects: ProjectView[],
  sessions: SessionView[],
): PartitionedProjects {
  const groups = sidebar?.groups ?? []
  const agentlessStart = sidebar?.agentless_start ?? null

  const names = new Map<string, string>()
  const orphanIds: string[] = []
  const agentless = new Set<string>()
  groups.forEach((group, index) => {
    names.set(group.project_id, group.name)
    if (group.orphaned) orphanIds.push(group.project_id)
    if (agentlessStart !== null && index >= agentlessStart) {
      agentless.add(group.project_id)
    }
  })

  const grouped = new Map<string, SessionView[]>()
  for (const id of names.keys()) grouped.set(id, [])
  for (const session of sessions) {
    const projectId = workspaceProjectId(session.workspace)
    if (projectId) grouped.get(projectId)?.push(session)
  }

  const withAgents: string[] = []
  const withoutAgents: string[] = []
  for (const project of projects) {
    if (!names.has(project.id)) continue
    if (agentless.has(project.id)) withoutAgents.push(project.id)
    else withAgents.push(project.id)
  }
  withAgents.push(...orphanIds)

  const orphanSet = new Set(orphanIds)
  const realOrder = [...withAgents, ...withoutAgents].filter(
    (id) => !orphanSet.has(id),
  )

  const projectName = (id: string) => names.get(id) ?? id.slice(0, 8)
  return { grouped, withAgents, withoutAgents, realOrder, projectName }
}
