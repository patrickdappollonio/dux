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
import { RetryButton } from "@/components/ui/retry-button"
import { useEffect, useRef, useState } from "react"
import { closeDeleteProject, deleteProject, useDux } from "@/lib/store"
import {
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
import { errorNotice, spoken } from "@/lib/jsonRequest"
import { type DeleteWorktreesPlan, projectsApi } from "@/lib/projectsApi"
import { sessionsApi } from "@/lib/sessionsApi"
import {
  deleteProjectAskingGitProse,
  deleteProjectDescriptionProse,
  deleteProjectGoingProse,
  deleteProjectKeptProse,
  deleteProjectPlanFailedProse,
  deleteProjectStillAskingProse,
  projectLostCommitsProse,
} from "@/lib/projectConfirm"
import { type Prose, proseText, renderProse } from "@/lib/prose"

type WorktreeFilesState =
  | { kind: "answer"; answer: UncommittedAnswer }
  | { kind: "failed"; prose: Prose }

/** What git has said about this open: not yet, a plan, or why it could not. */
type PlanState =
  | { kind: "looking" }
  | { kind: "ready"; plan: DeleteWorktreesPlan }
  | { kind: "failed"; prose: Prose }

// Asks git what the delete does with each worktree, once per open, again
// when `agents` (the project's agents and their folders) change and when
// `retry` is called. The dialog shows nothing the answer did not give: until
// it has come, and after a read that failed, the plan is not known.
function useDeletePlan(open: boolean, projectId: string | null, agents: string) {
  // Counts the opens, so an answer of an earlier open never stands in for this one.
  const [seen, setSeen] = useState({ open, opening: 0 })
  if (seen.open !== open) setSeen({ open, opening: seen.opening + 1 })
  const [attempt, setAttempt] = useState(0)
  const [answer, setAnswer] = useState<{ for: string; state: PlanState } | null>(null)
  const key = open && projectId !== null ? `${seen.opening}\n${attempt}\n${projectId}\n${agents}` : null
  useEffect(() => {
    if (key === null || projectId === null) return
    let live = true
    projectsApi.deleteWorktreesPlan(projectId).then(
      (plan) => {
        if (live) setAnswer({ for: key, state: { kind: "ready", plan } })
      },
      (e: unknown) => {
        if (!live) return
        const reason = spoken(errorNotice(e, ""))
        setAnswer({
          for: key,
          state: {
            kind: "failed",
            prose: [
              ...deleteProjectPlanFailedProse(),
              ...(reason === null ? [] : [" ", ...(typeof reason === "string" ? [reason] : reason)]),
            ],
          },
        })
      },
    )
    return () => {
      live = false
    }
  }, [key, projectId])
  const state: PlanState =
    answer !== null && answer.for === key ? answer.state : { kind: "looking" }
  return { state, retry: () => setAttempt((n) => n + 1) }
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
  // An agent's own delete starting or ending changes what this delete does
  // with its branches, and another project's delete deciding which branches
  // it removes changes which stay, so git is asked again then too.
  const agents = [
    ...projectSessions.map((s, index) => {
      const worktree = worktrees[index]
      return `${s.id}:${worktree.kind === "none" ? "" : worktree.path}`
    }),
    `deleting:${(project?.deletes_under_way ?? []).join(",")}`,
  ].join("\n")
  const { state: planState, retry } = useDeletePlan(isOpen, deleteProjectTarget, agents)
  const plan = planState.kind === "ready" ? planState.plan : null
  const labelOf = (path: string) => {
    for (const w of worktrees) {
      if (w.kind !== "none" && w.path === path && w.label !== "") return w.label
    }
    return path
  }
  const labels =
    plan === null
      ? null
      : {
          removed: plan.removed.map(labelOf),
          holding: plan.holding.map(labelOf),
          persons: plan.persons.map(labelOf),
          holding_others: plan.holding_others.map(labelOf),
        }
  const kept = labels === null ? [] : deleteProjectKeptProse(labels)
  const goingLead = deleteProjectGoingProse(plan?.removed.length ?? 0)
  // One agent per worktree that goes: its uncommitted files go with it.
  const asked = new Set<string>()
  const going = projectSessions.flatMap((s, index) => {
    const worktree = worktrees[index]
    if (worktree.kind !== "duxs" || plan === null || !plan.removed.includes(worktree.path))
      return []
    if (asked.has(worktree.path)) return []
    asked.add(worktree.path)
    return [{ id: s.id, name: sessionLabel(s) }]
  })
  const notes = useProjectWorktreeNotes(isOpen, going)
  // The commits each agent's branches hold alone go with them.
  const commits = (plan?.lost_commits ?? []).flatMap((lost) => {
    const session = projectSessions.find((s) => s.id === lost.session_id)
    if (session === undefined) return []
    const prose = projectLostCommitsProse(
      sessionLabel(session),
      lost.count !== null && lost.has_remote_refs !== null
        ? { count: lost.count, has_remote_refs: lost.has_remote_refs }
        : { failed: lost.error ?? "no count came back" },
    )
    return prose === null ? [] : [{ id: `commits:${lost.session_id}`, prose }]
  })
  const losses = [
    ...notes
      .filter(({ note }) => note.tone !== "quiet")
      .map(({ id, note }) => ({ id, prose: note.prose })),
    ...commits,
  ]
  const looking = notes.filter(({ note }) => note.tone === "quiet")
  const removedCount = plan?.removed.length ?? 0

  async function handleConfirm() {
    if (!deleteProjectTarget) return
    const target = deleteProjectTarget
    const done = await confirm((accepted) => deleteProject(target, accepted))
    if (done) closeDeleteProject()
  }

  // The confirm waits for git's answer, so its words say what git said and
  // never change under a pointer that could press it.
  const guarded = guardedConfirmAction({
    verb:
      removedCount > 0
        ? `Delete project and ${formatRegularCount(removedCount, "worktree")}`
        : "Delete project",
    drivenHint: drivenElsewhereHint(driven),
    blockers,
    pending,
    onConfirm: () => void handleConfirm(),
  })
  const confirmAction =
    planState.kind === "ready"
      ? guarded
      : {
          ...guarded,
          disabledReason:
            guarded.disabledReason ??
            (planState.kind === "looking"
              ? proseText(deleteProjectStillAskingProse())
              : `${proseText(deleteProjectPlanFailedProse())} Retry first.`),
        }

  const body =
    planState.kind !== "ready" ||
    goingLead !== null ||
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
      description={renderProse(deleteProjectDescriptionProse(name, agentCount, labels))}
      cancelLabel="Cancel"
      safeRef={cancelRef}
      confirm={confirmAction}
    >
      {body ? (
        <>
          {planState.kind === "looking" && (
            <p className="text-sm text-muted-foreground">
              {renderProse(deleteProjectAskingGitProse())}
            </p>
          )}
          {planState.kind === "failed" && (
            <div className="flex flex-col items-start gap-3">
              <DialogCallout
                kind="caution"
                announce="alert"
                data-testid="delete-project-plan-failed"
              >
                <p>{renderProse(planState.prose)}</p>
              </DialogCallout>
              <RetryButton onRetry={retry} />
            </div>
          )}
          {(goingLead !== null || kept.length > 0) && (
            <DialogCallout
              kind="caution"
              lead={goingLead === null ? undefined : renderProse(goingLead)}
              data-testid="delete-project-worktrees"
            >
              {kept.map((sentence, index) => (
                <p key={index}>{renderProse(sentence)}</p>
              ))}
            </DialogCallout>
          )}
          {losses.length > 0 && (
            <DialogCallout kind="destroys" data-testid="delete-project-losses">
              {losses.map(({ id, prose }) => (
                <p key={id}>{renderProse(prose)}</p>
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
