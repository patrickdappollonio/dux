import { useEffect, useState } from "react"

import { CheckboxRow } from "@/components/CheckboxRow"
import { DialogCallout } from "@/components/DialogCallout"
import { Modal, useHeldWhileClosed } from "@/components/modal"
import { AgentNameInput } from "@/components/AgentNameFields"
import { FormGroup } from "@/components/ui/form-group"
import { INVALID_AGENT_NAME, isValidAgentName } from "@/lib/agentName"
import { matchWorkspace, standaloneAgentDefaultName } from "@/lib/agentWorkspace"
import { renderProse } from "@/lib/prose"
import {
  renameBlockedReason,
  renameBranchNoteProse,
} from "@/lib/renameAgent"
import { sessionsApi } from "@/lib/sessionsApi"
import {
  closeRename,
  setRenameBranch,
  setRenameDraft,
  submitRename,
  useDux,
} from "@/lib/store"

// Dialog to rename an agent and optionally its git branch.
export function RenameSessionDialog() {
  const live = useDux()
  const isOpen = live.renameTarget !== null
  const renameTarget = useHeldWhileClosed(isOpen, live.renameTarget)
  const renameDraft = useHeldWhileClosed(isOpen, live.renameDraft)
  const renameBranch = useHeldWhileClosed(isOpen, live.renameBranch)
  const renamePending = useHeldWhileClosed(isOpen, live.renamePending)
  const spine = useHeldWhileClosed(isOpen, live.spine)
  const session = spine?.sessions.find((s) => s.id === renameTarget)
  const branch = session
    ? matchWorkspace<string | null>(session.workspace, {
        managed: (w) => w.branch_name,
        folder: () => null,
      })
    : null
  const fallbackName = session
    ? matchWorkspace(session.workspace, {
        managed: (w) => w.branch_name,
        folder: (w) => standaloneAgentDefaultName(w.folder_path),
      })
    : ""
  const branchNamed = branch !== null
  // Server-computed open/draft PR warning so every surface agrees.
  const openPr = branch !== null ? (session?.rename_warning_pr ?? null) : null

  // Whether the branch has a pushed copy, tagged with the agent it was asked
  // about so an answer that lands after the dialog moved on is ignored.
  const [pushedAnswer, setPushedAnswer] = useState<{
    id: string
    pushed: boolean
  } | null>(null)
  const pushed = pushedAnswer?.id === renameTarget && pushedAnswer.pushed

  const open = renameTarget !== null && session !== undefined

  useEffect(() => {
    if (!open || !branchNamed || !renameTarget) return
    let live = true
    const id = renameTarget
    sessionsApi
      .branchPushed(id)
      .then((answer) => {
        if (live) setPushedAnswer({ id, pushed: answer.pushed === true })
      })
      // No answer is no warning: the box still says what it does.
      .catch(() => {})
    return () => {
      live = false
    }
  }, [open, branchNamed, renameTarget])

  const invalidNonEmpty =
    renameDraft.trim() !== "" &&
    !isValidAgentName(renameDraft.trim())
  const blocked = renameBlockedReason(renameDraft, renameBranch, branchNamed)
  const canSave = !invalidNonEmpty && blocked === null && !renamePending
  const saveRefusal = invalidNonEmpty ? INVALID_AGENT_NAME : blocked
  const warns = openPr !== null || pushed

  function handleSubmit() {
    if (!canSave) return
    void submitRename()
  }

  return (
    <Modal
      kind="form"
      open={isOpen}
      vanished={isOpen && session === undefined}
      onClose={closeRename}
      row={renameTarget === null ? null : { sessionId: renameTarget }}
      title="Rename agent"
      description={
        branchNamed
          ? "Sets the name this agent shows. Leave it empty to show its branch name again."
          : "Sets the name this agent shows. Leave it empty to show its folder's name again."
      }
      submit={{
        label: "Save",
        tone: "primary",
        onSelect: handleSubmit,
        busy: renamePending,
        disabledReason: saveRefusal,
      }}
    >
      <FormGroup
        layout="stacked"
        control="single"
        spokenName="Agent name"
        help="Any name git accepts for a branch."
        invalid={invalidNonEmpty}
      >
        {(field) => (
          <AgentNameInput
            field={field}
            value={renameDraft}
            onChange={setRenameDraft}
            onSubmit={handleSubmit}
            placeholder={fallbackName}
            generating={false}
            autoFocus={false}
          />
        )}
      </FormGroup>
      {branch !== null && (
        <CheckboxRow
          id="rename-branch"
          checked={renameBranch}
          onCheckedChange={(checked) => setRenameBranch(checked)}
          help={renderProse(renameBranchNoteProse(branch, openPr, pushed))}
          helpTone={warns ? "warning" : undefined}
        >
          Also rename the git branch
        </CheckboxRow>
      )}
      {blocked !== null ? (
        // The user's own tick or edit brought it up, so it is announced.
        <DialogCallout kind="caution" announce="alert">
          {blocked}
        </DialogCallout>
      ) : null}
    </Modal>
  )
}
