import {
  AttachedSection,
  DrivenElsewhereSection,
} from "@/components/AttachedSection"
import { guardedConfirmAction } from "@/components/guardedConfirmAction"
import {
  drivenElsewhereHint,
  useProjectDrivenElsewhere,
} from "@/hooks/use-agent-active-elsewhere"
import { useAttachedOverride } from "@/hooks/use-attached-override"
import { Modal } from "@/components/modal"
import { useEffect, useRef, useState } from "react"
import { WorktreeFilesNote } from "@/components/WorktreeFilesNote"
import { closeDeleteProject, deleteProject, useDux } from "@/lib/store"
import { sessionLabel, workspaceProjectId } from "@/lib/agentWorkspace"
import {
  type UncommittedAnswer,
  uncommittedAnswer,
  worktreeFilesNote,
} from "@/lib/deleteAgent"
import { errorNotice } from "@/lib/jsonRequest"
import { sessionsApi } from "@/lib/sessionsApi"
import { deleteProjectProse } from "@/lib/projectConfirm"
import { type Prose, proseText, renderProse } from "@/lib/prose"

type WorktreeFilesState =
  | { kind: "answer"; answer: UncommittedAnswer }
  | { kind: "failed"; prose: Prose }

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

// Cascade counterpart to `RemoveProjectDialog` that also deletes every agent's worktree on disk.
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
  // A project's agents are all managed, and every worktree goes with it.
  const worktrees = projectSessions.map((s) => ({
    id: s.id,
    name: sessionLabel(s),
  }))
  const notes = useProjectWorktreeNotes(isOpen, worktrees)

  async function handleConfirm() {
    if (!deleteProjectTarget) return
    const target = deleteProjectTarget
    const done = await confirm((accepted) => deleteProject(target, accepted))
    if (done) closeDeleteProject()
  }

  return (
    <Modal
      kind="confirm"
      open={deleteProjectTarget !== null}
      vanished={!present}
      onClose={closeDeleteProject}
      title="Delete project?"
      description={renderProse(deleteProjectProse(name, agentCount))}
      cancelLabel="Cancel"
      safeRef={cancelRef}
      confirm={guardedConfirmAction({
        verb: "Delete",
        drivenHint: drivenElsewhereHint(driven),
        blockers,
        pending,
        onConfirm: () => void handleConfirm(),
      })}
    >
      {notes.length > 0 || driven.length > 0 || blockers?.length ? (
        <>
          {notes.length > 0 && (
            <div className="flex flex-col gap-1">
              {notes.map(({ id, note }) => (
                <WorktreeFilesNote key={id} note={note} />
              ))}
            </div>
          )}
          <DrivenElsewhereSection driven={driven} />
          <AttachedSection blockers={blockers} />
        </>
      ) : null}
    </Modal>
  )
}
