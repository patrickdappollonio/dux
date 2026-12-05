import { useState } from "react"

import { AttachedSection } from "@/components/AttachedSection"
import { guardedConfirmAction } from "@/components/guardedConfirmAction"
import { CheckboxRow } from "@/components/CheckboxRow"
import { Modal } from "@/components/modal"
import { useAttachedOverride } from "@/hooks/use-attached-override"
import { managedWorkspace } from "@/lib/agentWorkspace"
import { renderProse } from "@/lib/prose"
import {
  recreateConfirmProse,
  recreateRestartCheckboxProse,
  recreateView,
} from "@/lib/recreateWorkingCopy"
import {
  closeRecreateWorkingCopy,
  recreateWorkingCopy,
  useDux,
} from "@/lib/store"

export function ConfirmRecreateWorkingCopyDialog() {
  const { recreateWorkingCopyTarget, spine } = useDux()

  const session = recreateWorkingCopyTarget
    ? spine?.sessions.find((s) => s.id === recreateWorkingCopyTarget)
    : undefined
  const managed = session ? managedWorkspace(session.workspace) : null
  const view = managed && session ? recreateView(managed, session.provider) : null
  const offer = view?.restart_offer ?? []

  // Also treat a working copy that reappeared on disk as vanished.
  const present = session !== undefined && managed?.worktree_missing === true
  const isOpen = recreateWorkingCopyTarget !== null && present
  const { blockers, pending, cancelRef, confirm } = useAttachedOverride(
    isOpen,
    recreateWorkingCopyTarget,
  )

  // Default to restarting offered tabs because they cannot follow the recreated directory.
  const [restart, setRestart] = useState({
    target: recreateWorkingCopyTarget,
    ticked: true,
  })
  if (restart.target !== recreateWorkingCopyTarget) {
    setRestart({ target: recreateWorkingCopyTarget, ticked: true })
  }
  const restartTabs = offer.length > 0 && restart.ticked
  // Only a restart stops anything, so only it can be refused for somebody.
  const shownBlockers = restartTabs ? blockers : null

  async function handleConfirm() {
    if (!recreateWorkingCopyTarget) return
    const target = recreateWorkingCopyTarget
    const done = await confirm((accepted) =>
      recreateWorkingCopy(target, restartTabs, restartTabs ? accepted : null),
    )
    if (done) closeRecreateWorkingCopy()
  }

  return (
    <Modal
      kind="confirm"
      open={recreateWorkingCopyTarget !== null}
      vanished={!present}
      onClose={closeRecreateWorkingCopy}
      row={recreateWorkingCopyTarget === null ? null : { sessionId: recreateWorkingCopyTarget }}
      title="Recreate working copy?"
      description={
        managed && view ? (
          <span className="whitespace-pre-line">
            {renderProse(
              recreateConfirmProse(
                managed.worktree_label ?? managed.worktree_path,
                managed.branch_name,
                managed.source_branch,
                managed.conversation_resumes === true,
                view.running,
              ),
            )}
          </span>
        ) : null
      }
      cancelLabel="Cancel"
      safeRef={cancelRef}
      confirm={guardedConfirmAction({
        verb: "Recreate",
        blockers: shownBlockers,
        pending,
        onConfirm: () => void handleConfirm(),
      })}
    >
      {offer.length > 0 || shownBlockers?.length ? (
        <>
          {offer.length > 0 && (
            <CheckboxRow
              id="recreate-restart-tabs"
              checked={restart.ticked}
              onCheckedChange={(ticked) =>
                setRestart({ target: recreateWorkingCopyTarget, ticked })
              }
            >
              {renderProse(recreateRestartCheckboxProse(offer))}
            </CheckboxRow>
          )}
          <AttachedSection blockers={shownBlockers} />
        </>
      ) : null}
    </Modal>
  )
}
