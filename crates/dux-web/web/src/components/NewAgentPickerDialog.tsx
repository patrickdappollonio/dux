import { FolderPlus } from "lucide-react"
import { useMemo, useRef, useState } from "react"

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
    projectAddsSent,
    projectAddMade,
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
  const [frozenIds] = useState(() =>
    orderProjectsByRecency(candidates, sessions).map((project) => project.id),
  )
  // The count of adds sent when the Add a new project button was first
  // pressed: a project a later add says it made is the person's, shown first
  // once it is in the list.
  const [addsBefore, setAddsBefore] = useState<number | null>(null)
  // Every project the person's adds made, newest first; each stays above the
  // rows the dialog opened with.
  const [madeIds, setMadeIds] = useState<string[]>([])
  const made = projectAddMade
  if (
    addsBefore !== null &&
    made !== null &&
    made.add > addsBefore &&
    !madeIds.includes(made.id)
  ) {
    setMadeIds([made.id, ...madeIds])
  }
  const addedId = madeIds.find((id) => candidates.some((project) => project.id === id)) ?? null
  const projects = useMemo(
    () =>
      applyFrozenOrder(
        [...madeIds, ...frozenIds.filter((id) => !madeIds.includes(id))],
        candidates,
      ),
    [frozenIds, candidates, madeIds],
  )
  const searchField = useRef<HTMLInputElement | null>(null)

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
  // A filter typed before the add would hide the project it made, so it is
  // cleared as that project first shows.
  const [clearedFor, setClearedFor] = useState<string | null>(null)
  if (addedId !== null && addedId !== clearedFor) {
    setClearedFor(addedId)
    search.setQuery("")
  }
  const unavailableReason = workspaceUnreachable ? WORKSPACE_UNREACHABLE_REASON : null
  const addProject: ModalDoor = {
    label: "Add a new project…",
    description: creationDescription("add-project-picker"),
    icon: FolderPlus,
    onSelect: () => {
      setAddsBefore((before) => before ?? projectAddsSent)
      // Focus goes back to where it was when the add dialog closes, so it is
      // the search field Enter picks from, not this button; a finger's keyboard
      // stays down.
      if (!coarse) searchField.current?.focus()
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
        fieldProps: {
          ...search.pick.fieldProps,
          // The modal owns the field's element; its focus is how this dialog
          // learns which field is its own.
          onFocus: (event) => {
            searchField.current = event.currentTarget
            search.pick.fieldProps.onFocus()
          },
        },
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
