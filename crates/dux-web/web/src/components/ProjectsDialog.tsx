import { FolderPlus, GitBranch, TriangleAlert } from "lucide-react"
import { useMemo, useState } from "react"

import { Modal, useModalLifetime } from "@/components/modal"
import { ProjectRows } from "@/components/ProjectList"
import { useProjectSearch, type ProjectListRow } from "@/components/projectSearch"
import { ProjectMenuItems } from "@/components/ProjectMenuItems"
import { StartTruncatedText } from "@/components/StartTruncatedText"
import { ScrollList } from "@/components/ui/scroll-list"
import { formatRegularCount } from "@/lib/formatRegularCount"
import { PROJECT_FOLDER_MISSING } from "@/lib/projects"
import {
  applyFrozenOrder,
  orderProjectsByRecency,
  projectAgentCounts,
} from "@/lib/projectOrder"
import {
  WORKSPACE_UNREACHABLE_REASON,
  closeProjects,
  isWorkspaceUnreachable,
  openAddProject,
  useDux,
} from "@/lib/store"
import type { ProjectView, SidebarGroup } from "@/lib/types"

// Manageable list of all projects and orphaned groups; project dialogs open
// over this list, while actions that navigate away close it via `onLeave`.
export function ProjectsDialog() {
  const { projectsDialogOpen } = useDux()
  const life = useModalLifetime(projectsDialogOpen)
  // Keyed by the open, so the frozen order and the search reset on each one.
  return life.mounted ? (
    <ProjectsBody key={life.epoch} open={projectsDialogOpen} onClosed={life.onClosed} />
  ) : null
}

type Entry =
  | { id: string; kind: "project"; project: ProjectView }
  | { id: string; kind: "orphan"; group: SidebarGroup }

function ProjectsBody({ open, onClosed }: { open: boolean; onClosed: () => void }) {
  const dux = useDux()
  const { spine } = dux
  const workspaceUnreachable = isWorkspaceUnreachable(dux)
  const sessions = useMemo(() => spine?.sessions ?? [], [spine])
  const entries = useMemo<Entry[]>(() => {
    const projects: Entry[] = (spine?.projects ?? []).map((project) => ({
      id: project.id,
      kind: "project",
      project,
    }))
    // Read from the sidebar groups, where the Remove dialog reads an orphan's
    // name too, so the two cannot disagree about what the ghost is called.
    const orphans: Entry[] = (spine?.sidebar.groups ?? [])
      .filter((group) => group.orphaned)
      .map((group) => ({ id: group.project_id, kind: "orphan", group }))
    return [...projects, ...orphans]
  }, [spine])

  // Snapshot row order on open so live updates do not shift rows under the pointer.
  const [frozenIds] = useState(() => [
    ...orderProjectsByRecency(spine?.projects ?? [], sessions).map(
      (project) => project.id,
    ),
    ...entries.filter((entry) => entry.kind === "orphan").map((e) => e.id),
  ])
  const ordered = useMemo(
    () => applyFrozenOrder(frozenIds, entries),
    [frozenIds, entries],
  )
  const agentCounts = useMemo(() => projectAgentCounts(sessions), [sessions])

  const rows: ProjectListRow[] = ordered.map((entry) => {
    const label = formatRegularCount(agentCounts.get(entry.id) ?? 0, "agent")
    if (entry.kind === "orphan") {
      return {
        id: entry.id,
        name: entry.group.name,
        label,
        detail: (
          <DetailLine>
            <Warning>Project record is gone</Warning>
          </DetailLine>
        ),
      }
    }
    const { project } = entry
    return {
      id: project.id,
      name: project.name,
      label,
      detail: (
        <DetailLine>
          <StartTruncatedText text={project.path} className="font-mono" tooltip />
          {project.path_missing ? <Warning>{PROJECT_FOLDER_MISSING}</Warning> : null}
          <span className="flex shrink-0 items-center gap-1">
            <GitBranch className="size-3 shrink-0" />
            {project.leading_branch ?? "no base yet"}
          </span>
        </DetailLine>
      ),
    }
  })

  // Without a pick, Enter picks nothing and a row's own button opens its menu.
  const search = useProjectSearch(rows, undefined)
  return (
    <Modal
      kind="picker"
      open={open}
      onClose={closeProjects}
      onClosed={onClosed}
      size="lg"
      title="Projects"
      description="Every project dux knows about. Open one to see its actions."
      search={{
        value: search.query,
        onChange: search.setQuery,
        label: "Search projects",
        fieldProps: search.pick.fieldProps,
      }}
      steadyHeight
      doors={[
        {
          label: "Add a new project…",
          icon: FolderPlus,
          onSelect: openAddProject,
          disabledReason: workspaceUnreachable ? WORKSPACE_UNREACHABLE_REASON : null,
        },
      ]}
    >
      <ScrollList scroll="enclosing">
        <ProjectRows
          search={search}
          heading="Choose a project"
          menu={(id) => <ProjectMenuItems id={id} onLeave={closeProjects} />}
        />
      </ScrollList>
    </Modal>
  )
}

function DetailLine({ children }: { children: React.ReactNode }) {
  return (
    <span className="flex min-w-0 items-center gap-2 text-xs text-muted-foreground">
      {children}
    </span>
  )
}

function Warning({ children }: { children: React.ReactNode }) {
  return (
    <span className="flex shrink-0 items-center gap-1 text-dux-warning">
      <TriangleAlert className="size-3 shrink-0" />
      {children}
    </span>
  )
}
