import {
  AttachedSection,
  DrivenElsewhereSection,
} from "@/components/AttachedSection"
import { DialogCallout } from "@/components/DialogCallout"
import { guardedConfirmAction } from "@/components/guardedConfirmAction"
import {
  drivenElsewhereHint,
  useProjectDrivenElsewhere,
} from "@/hooks/use-agent-active-elsewhere"
import { useAttachedOverride } from "@/hooks/use-attached-override"
import { Modal } from "@/components/modal"
import { useEffect, useRef, useState } from "react"
import { closeDeleteProject, deleteProject, useDux } from "@/lib/store"
import {
  type AgentWorktree,
  agentWorktree,
  sessionLabel,
  workspaceProjectId,
} from "@/lib/agentWorkspace"
import {
  type UncommittedAnswer,
  uncommittedAnswer,
  worktreeFilesNote,
} from "@/lib/deleteAgent"
import { formatRegularCount } from "@/lib/formatRegularCount"
import { errorNotice } from "@/lib/jsonRequest"
import { type DeleteWorktreesPlan, projectsApi } from "@/lib/projectsApi"
import { sessionsApi } from "@/lib/sessionsApi"
import {
  deleteProjectKeptProse,
  deleteProjectLeadProse,
} from "@/lib/projectConfirm"
import { type Prose, proseText, renderProse } from "@/lib/prose"

type WorktreeFilesState =
  | { kind: "answer"; answer: UncommittedAnswer }
  | { kind: "failed"; prose: Prose }

/** What the delete does with each worktree before dux has asked git: the
 * person's stay, one of dux's with one of theirs inside stays, the rest go. */
function planFromRecords(worktrees: readonly AgentWorktree[]): DeleteWorktreesPlan {
  const once = (kind: "duxs" | "persons") => [
    ...new Set(worktrees.flatMap((w) => (w.kind === kind ? [w.path] : []))),
  ]
  const persons = once("persons")
  const holds = (path: string) => persons.some((inner) => inner.startsWith(`${path}/`))
  const duxs = once("duxs")
  return {
    removed: duxs.filter((path) => !holds(path)),
    holding: duxs.filter(holds),
    holding_others: [],
    persons,
  }
}

// The plan git answers for this open, or null until it has; a failed read
// leaves the plan from dux's records.
function useDeletePlan(open: boolean, projectId: string | null) {
  const [answer, setAnswer] = useState<{ for: string; plan: DeleteWorktreesPlan } | null>(null)
  const key = open ? projectId : null
  useEffect(() => {
    if (key === null) return
    let live = true
    projectsApi.deleteWorktreesPlan(key).then(
      (plan) => {
        if (live) setAnswer({ for: key, plan })
      },
      () => {},
    )
    return () => {
      live = false
    }
  }, [key])
  return answer !== null && answer.for === key ? answer.plan : null
}

// Advisory per-worktree uncommitted-file notes, re-queried on each open without blocking confirm.
function useProjectWorktreeNotes(
  open: boolean,
  agents: readonly { id: string; name: string }[],
) {
  // Increments a generation counter on each open/close to discard stale async replies.
  const [seen, setSeen] = useState({ open, opening: 0 })
  if (seen.open !== open) setSeen({ open, opening: seen.opening + 1 })
  const opening = seen.opening
  const [answers, setAnswers] = useState<{
    opening: number
    byId: ReadonlyMap<string, WorktreeFilesState>
  }>(() => ({ opening, byId: new Map() }))
  const asked = useRef({ opening, ids: new Set<string>() })
  const live = useRef(true)
  useEffect(() => {
    live.current = true
    return () => {
      live.current = false
    }
  }, [])
  const ids = open ? agents.map((agent) => agent.id).join("\n") : ""
  useEffect(() => {
    if (asked.current.opening !== opening) asked.current = { opening, ids: new Set() }
    for (const id of ids.split("\n")) {
      if (id === "" || asked.current.ids.has(id)) continue
      asked.current.ids.add(id)
      sessionsApi
        .uncommittedFiles(id)
        .then(
          (wire): WorktreeFilesState => ({
            kind: "answer",
            answer: uncommittedAnswer(wire.uncommitted_files, wire.uncommitted_files_error),
          }),
          (e: unknown): WorktreeFilesState => {
            const notice = errorNotice(e, "dux could not look for uncommitted files.")
            return {
              kind: "failed",
              prose: typeof notice === "string" ? [notice] : notice,
            }
          },
        )
        .then((answer) => {
          if (!live.current) return
          setAnswers((prev) =>
            prev.opening > opening
              ? prev
              : {
                  opening,
                  byId: new Map(prev.opening === opening ? prev.byId : []).set(id, answer),
                },
          )
        })
    }
  }, [ids, opening])
  const byId = answers.opening === opening ? answers.byId : new Map<string, WorktreeFilesState>()
  if (!open) return []
  const seenFailed = new Set<string>()
  return agents.flatMap((agent) => {
    const entry = byId.get(agent.id)
    if (entry?.kind === "failed") {
      const text = proseText(entry.prose)
      if (seenFailed.has(text)) return []
      seenFailed.add(text)
      return [{ id: agent.id, note: { prose: entry.prose, tone: "failed" as const } }]
    }
    const note = worktreeFilesNote(agent.name, entry?.answer ?? null)
    return note === null ? [] : [{ id: agent.id, note }]
  })
}

// Cascade counterpart to `RemoveProjectDialog` that also deletes the worktrees dux made for its agents.
export function DeleteProjectDialog() {
  const { deleteProjectTarget, spine } = useDux()

  const project = spine?.projects.find((p) => p.id === deleteProjectTarget)
  const present = project !== undefined
  const isOpen = deleteProjectTarget !== null && present
  const { blockers, pending, cancelRef, confirm } = useAttachedOverride(
    isOpen,
    deleteProjectTarget,
  )
  const driven = useProjectDrivenElsewhere(deleteProjectTarget)
  const name = project?.name
  const projectSessions =
    spine?.sessions.filter(
      (s) => workspaceProjectId(s.workspace) === deleteProjectTarget,
    ) ?? []
  const agentCount = projectSessions.length
  const worktrees = projectSessions.map((s) => agentWorktree(s.workspace))
  const plan = useDeletePlan(isOpen, deleteProjectTarget) ?? planFromRecords(worktrees)
  const labelOf = (path: string) => {
    for (const w of worktrees) {
      if (w.kind !== "none" && w.path === path && w.label !== "") return w.label
    }
    return path
  }
  const labels = {
    removed: plan.removed.map(labelOf),
    holding: plan.holding.map(labelOf),
    persons: plan.persons.map(labelOf),
    holding_others: plan.holding_others.map(labelOf),
  }
  const kept = deleteProjectKeptProse(labels)
  // One agent per worktree that goes: its uncommitted files go with it.
  const asked = new Set<string>()
  const going = projectSessions.flatMap((s, index) => {
    const worktree = worktrees[index]
    if (worktree.kind !== "duxs" || !plan.removed.includes(worktree.path)) return []
    if (asked.has(worktree.path)) return []
    asked.add(worktree.path)
    return [{ id: s.id, name: sessionLabel(s) }]
  })
  const notes = useProjectWorktreeNotes(isOpen, going)
  const losses = notes.filter(({ note }) => note.tone !== "quiet")
  const looking = notes.filter(({ note }) => note.tone === "quiet")
  const removedCount = plan.removed.length

  async function handleConfirm() {
    if (!deleteProjectTarget) return
    const target = deleteProjectTarget
    const done = await confirm((accepted) => deleteProject(target, accepted))
    if (done) closeDeleteProject()
  }

  const body =
    kept.length > 0 ||
    notes.length > 0 ||
    driven.length > 0 ||
    (blockers !== null && blockers.length > 0)

  return (
    <Modal
      kind="confirm"
      open={deleteProjectTarget !== null}
      vanished={!present}
      onClose={closeDeleteProject}
      title="Delete project?"
      description={renderProse(deleteProjectLeadProse(name, agentCount, labels))}
      cancelLabel="Cancel"
      safeRef={cancelRef}
      confirm={guardedConfirmAction({
        verb:
          removedCount > 0
            ? `Delete project and ${formatRegularCount(removedCount, "worktree")}`
            : "Delete project",
        drivenHint: drivenElsewhereHint(driven),
        blockers,
        pending,
        onConfirm: () => void handleConfirm(),
      })}
    >
      {body ? (
        <>
          {kept.length > 0 && (
            <DialogCallout kind="caution" data-testid="delete-project-kept">
              {kept.map((sentence, index) => (
                <p key={index}>{renderProse(sentence)}</p>
              ))}
            </DialogCallout>
          )}
          {losses.length > 0 && (
            <DialogCallout kind="destroys" data-testid="delete-project-losses">
              {losses.map(({ id, note }) => (
                <p key={id}>{renderProse(note.prose)}</p>
              ))}
            </DialogCallout>
          )}
          {looking.map(({ id, note }) => (
            <p key={id} className="text-sm text-muted-foreground">
              {renderProse(note.prose)}
            </p>
          ))}
          <DrivenElsewhereSection driven={driven} />
          <AttachedSection blockers={blockers} />
        </>
      ) : null}
    </Modal>
  )
}
