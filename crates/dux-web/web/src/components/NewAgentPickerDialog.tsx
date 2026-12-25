import { FolderPlus } from "lucide-react"
import { useMemo, useState } from "react"

import { Modal, useModalLifetime, type ModalDoor } from "@/components/modal"
import { useIsCoarsePointer } from "@/hooks/use-coarse-pointer"
import { ScrollList } from "@/components/ui/scroll-list"
import { ProjectRows } from "@/components/ProjectList"
import { useProjectSearch, type ProjectListRow } from "@/components/projectSearch"
import { ProjectMenuItems } from "@/components/ProjectMenuItems"
import {
  WORKSPACE_UNREACHABLE_REASON,
  closeNewAgentPicker,
  dismissNewAgentPicker,
  isWorkspaceUnreachable,
  openAddProject,
  openAttachWorktree,
  openCreateAgent,
  openCreateAgentFromPr,
  useDux,
} from "@/lib/store"
import {
  applyFrozenOrder,
  orderProjectsByRecency,
  projectAgentCounts,
} from "@/lib/projectOrder"
import { STANDALONE_AGENT_CREATION, creationDescription } from "@/lib/creationMenus"
import { formatRegularCount } from "@/lib/formatRegularCount"

// Project picker for creating an agent (plain, from PR, or from worktree);
// agents launch on the project's default provider and are retargeted later.
export function NewAgentPickerDialog() {
  const { newAgentPickerOpen } = useDux()
  const life = useModalLifetime(newAgentPickerOpen)
  // Keyed by the open, so each one starts with a fresh search and order.
  return life.mounted ? (
    <Picker key={life.epoch} open={newAgentPickerOpen} onClosed={life.onClosed} />
  ) : null
}

const INTENT_COPY = {
  new: {
    title: "New agent",
    description:
      "An agent is an AI coding session with its own branch and working copy. Run several at once on one project without them touching each other's files.",
  },
  from_pr: {
    title: "New agent from PR",
    description: "Pick a project to create an agent from a pull request.",
  },
  from_worktree: {
    title: "New agent from existing worktree",
    description:
      "Pick a project to see its worktrees. Adopt an unused one as an agent, or remove one you are done with.",
  },
} as const

function Picker({ open, onClosed }: { open: boolean; onClosed: () => void }) {
  const dux = useDux()
  const {
    spine,
    newAgentPickerIntent,
    newAgentPickerOnlyIds,
    projectWorktreeCounts,
    addProjectOpen,
    projectAddsSent,
  } = dux
  const coarse = useIsCoarsePointer()
  const workspaceUnreachable = isWorkspaceUnreachable(dux)
  // Default to "new" so a missing value (older state, a test that only sets
  // newAgentPickerOpen) still renders the standard create flow.
  const intent = newAgentPickerIntent ?? "new"
  const sessions = useMemo(() => spine?.sessions ?? [], [spine])
  // Narrowed when a PR reference matches multiple checkouts of the same repo.
  const candidates = useMemo(() => {
    const all = spine?.projects ?? []
    if (!newAgentPickerOnlyIds) return all
    const only = new Set(newAgentPickerOnlyIds)
    return all.filter((project) => only.has(project.id))
  }, [spine, newAgentPickerOnlyIds])
  // Snapshot recency order on open so live updates do not re-sort rows under
  // the pointer.
  const [frozenIds, setFrozenIds] = useState(() =>
    orderProjectsByRecency(candidates, sessions).map((project) => project.id),
  )
  // The project the Add a new project button made. The add dialog closes
  // before the project reaches the list, so the button arms this with the
  // projects known then; the first one past them is the one it added, unless
  // the dialog closed with nothing sent.
  const [adding, setAdding] = useState<{
    known: ReadonlySet<string>
    sent: number
    opened: boolean
  } | null>(null)
  const [addedId, setAddedId] = useState<string | null>(null)
  if (adding !== null) {
    const fresh = candidates.find((project) => !adding.known.has(project.id))
    if (fresh) {
      setAdding(null)
      setAddedId(fresh.id)
      setFrozenIds([fresh.id, ...frozenIds])
    } else if (addProjectOpen && !adding.opened) {
      setAdding({ ...adding, opened: true })
    } else if (!addProjectOpen && adding.opened && projectAddsSent === adding.sent) {
      setAdding(null)
    }
  }
  const projects = useMemo(
    () => applyFrozenOrder(frozenIds, candidates),
    [frozenIds, candidates],
  )

  const agentCounts = useMemo(() => projectAgentCounts(sessions), [sessions])

  function onProjectRow(projectId: string) {
    if (intent === "from_pr") {
      closeNewAgentPicker()
      openCreateAgentFromPr(projectId)
      return
    }
    if (intent === "from_worktree") {
      closeNewAgentPicker()
      // `true` adds a Back control in the Worktrees dialog returning to this list.
      openAttachWorktree(projectId, true)
      return
    }
    closeNewAgentPicker()
    openCreateAgent(projectId)
  }

  const rows: ProjectListRow[] = projects.map((project) => {
    const count = agentCounts.get(project.id) ?? 0
    // Omit the worktree label until counts arrive rather than showing a false
    // zero; empty projects read "none" and stay clickable.
    const worktreeCount = projectWorktreeCounts?.[project.id]
    const label =
      intent === "from_worktree"
        ? projectWorktreeCounts === undefined || projectWorktreeCounts === null
          ? null
          : (worktreeCount ?? 0) === 0
            ? "none"
            : formatRegularCount(worktreeCount ?? 0, "worktree")
        : formatRegularCount(count, "agent")
    return { id: project.id, name: project.name, label }
  })

  const search = useProjectSearch(rows, onProjectRow, addedId)
  const unavailableReason = workspaceUnreachable ? WORKSPACE_UNREACHABLE_REASON : null
  const addProject: ModalDoor = {
    label: "Add a new project…",
    description: creationDescription("add-project-picker"),
    icon: FolderPlus,
    onSelect: () => {
      setAdding({
        known: new Set(candidates.map((project) => project.id)),
        sent: projectAddsSent,
        opened: false,
      })
      // Focus goes back to where it was when the add dialog closes, so it is
      // the search field Enter picks from, not this button; a finger's keyboard
      // stays down.
      if (!coarse) {
        document.querySelector<HTMLInputElement>("[data-modal-search]")?.focus()
      }
      openAddProject()
    },
    disabledReason: unavailableReason,
  }
  const addStandalone: ModalDoor = {
    label: "Add standalone agent…",
    description: creationDescription("new-standalone-agent"),
    icon: STANDALONE_AGENT_CREATION.icon,
    onSelect: () => {
      closeNewAgentPicker()
      STANDALONE_AGENT_CREATION.run()
    },
    disabledReason: unavailableReason,
  }
  return (
    <Modal
      kind="picker"
      open={open}
      onClose={dismissNewAgentPicker}
      onClosed={onClosed}
      size="lg"
      title={INTENT_COPY[intent].title}
      description={INTENT_COPY[intent].description}
      search={{
        value: search.query,
        onChange: search.setQuery,
        label: "Search projects",
        fieldProps: search.pick.fieldProps,
      }}
      steadyHeight
      doors={intent === "new" ? [addProject, addStandalone] : [addProject]}
    >
      <ScrollList scroll="enclosing">
        <ProjectRows
          search={search}
          heading="Choose a project"
          onPick={onProjectRow}
          menu={(id) => <ProjectMenuItems id={id} onLeave={closeNewAgentPicker} />}
        />
      </ScrollList>
    </Modal>
  )
}
