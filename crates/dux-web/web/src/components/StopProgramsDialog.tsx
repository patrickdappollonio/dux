import { AttachedSection } from "@/components/AttachedSection"
import { ConfirmRefusal } from "@/components/ConfirmRefusal"
import { guardedConfirmAction } from "@/components/guardedConfirmAction"
import { Modal } from "@/components/modal"
import { useConfirmWait } from "@/hooks/use-confirm-wait"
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
 * the confirm then goes ahead over exactly those; any other refusal keeps the
 * dialog open with dux's sentence. */
export function StopProgramsDialog() {
  const { stopProgramsAsk, stopProgramsBusy } = useDux()
  const several = (stopProgramsAsk?.target.programs.length ?? 0) > 1
  const { blockers, pending, refusal, cancelRef, confirm } = useConfirmWait(
    stopProgramsAsk !== null,
    stopProgramsAsk && `${stopProgramsAsk.target.project_id}/${stopProgramsAsk.target.folder}`,
  )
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
      safeRef={cancelRef}
      confirm={guardedConfirmAction({
        verb: "Stop and delete",
        blockers,
        // The request is the hook's; once dux took it, the stop's own final is the store's.
        pending: pending || stopProgramsBusy,
        // The dialog closes when the stop ends, never on dux taking the request.
        onConfirm: () => void confirm((accepted) => stopProgramsAndDeleteWorktree(accepted)),
      })}
    >
      {stopProgramsAsk === null ? null : (
        <>
          <p className="text-sm">{renderProse(stopProgramsAsk.question)}</p>
          <AttachedSection blockers={blockers} />
          <ConfirmRefusal refusal={refusal} />
        </>
      )}
    </Modal>
  )
}
