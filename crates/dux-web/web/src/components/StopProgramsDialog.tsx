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
 * programs stop, the stop button spins and a way out only closes the dialog. */
export function StopProgramsDialog() {
  const { stopProgramsAsk, stopProgramsBusy } = useDux()
  const several = (stopProgramsAsk?.target.programs.length ?? 0) > 1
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
      confirm={{
        label: "Stop and delete",
        tone: "destructive",
        busy: stopProgramsBusy,
        onSelect: stopProgramsAndDeleteWorktree,
      }}
    >
      {stopProgramsAsk === null ? null : (
        <p className="text-sm">{renderProse(stopProgramsAsk.question)}</p>
      )}
    </Modal>
  )
}
