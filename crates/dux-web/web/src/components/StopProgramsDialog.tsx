import { useEffect, useRef } from "react"

import { AttachedSection } from "@/components/AttachedSection"
import { guardedConfirmAction } from "@/components/guardedConfirmAction"
import { Modal } from "@/components/modal"
import { renderProse } from "@/lib/prose"
import {
  closeStopPrograms,
  keepStopProgramsWorktree,
  stopProgramsAndDeleteWorktree,
  useDux,
} from "@/lib/store"

/** Asks whether to stop the programs still working in a worktree dux was
 * deleting and delete it, or keep it. Keep is the safe button; while the
 * programs stop, the stop button spins and a way out only closes the dialog.
 * A stop refused for a device attached to where a program runs names it, and
 * the confirm then goes ahead over exactly those. */
export function StopProgramsDialog() {
  const { stopProgramsAsk, stopProgramsBusy, stopProgramsBlockers } = useDux()
  const several = (stopProgramsAsk?.target.programs.length ?? 0) > 1
  const keepRef = useRef<HTMLButtonElement>(null)
  // Focus goes back to Keep when the refusal names somebody, so a repeated
  // keystroke cannot also go ahead over them.
  useEffect(() => {
    if (stopProgramsBlockers !== null) keepRef.current?.focus()
  }, [stopProgramsBlockers])
  return (
    <Modal
      kind="confirm"
      open={stopProgramsAsk !== null}
      onClose={() => {
        if (stopProgramsBusy) closeStopPrograms()
        else keepStopProgramsWorktree()
      }}
      historyEntry={false}
      title={several ? "Stop the programs in this worktree?" : "Stop the program in this worktree?"}
      cancelLabel="Keep the worktree"
      safeRef={keepRef}
      confirm={guardedConfirmAction({
        verb: "Stop and delete",
        blockers: stopProgramsBlockers,
        pending: stopProgramsBusy,
        onConfirm: stopProgramsAndDeleteWorktree,
      })}
    >
      {stopProgramsAsk === null ? null : (
        <>
          <p className="text-sm">{renderProse(stopProgramsAsk.question)}</p>
          <AttachedSection blockers={stopProgramsBlockers} />
        </>
      )}
    </Modal>
  )
}
