import { ConfirmRefusal } from "@/components/ConfirmRefusal"
import { Modal } from "@/components/modal"
import { InlineCode } from "@/components/ui/inline-code"
import { useConfirmWait } from "@/hooks/use-confirm-wait"
import { attachBodyProse, renderProse } from "@/lib/prose"
import {
  closeExistingBranch,
  confirmCreateWithExistingBranch,
  useDux,
} from "@/lib/store"

export function ConfirmUseExistingBranchDialog() {
  const { existingBranchTarget } = useDux()
  const name = existingBranchTarget?.name ?? ""
  const location =
    existingBranchTarget?.location === "remote" ? "remote" : "local"
  const { pending, refusal, confirm } = useConfirmWait(
    existingBranchTarget !== null,
    existingBranchTarget && `${existingBranchTarget.projectId}/${existingBranchTarget.name}`,
  )

  async function handleConfirm() {
    if (await confirm(() => confirmCreateWithExistingBranch())) closeExistingBranch()
  }

  return (
    <Modal
      kind="confirm"
      open={existingBranchTarget !== null}
      onClose={closeExistingBranch}
      // Opened by a server conflict rather than user navigation, so skip pushing a history entry.
      historyEntry={false}
      title={
        <>
          Attach to existing branch <InlineCode>{name}</InlineCode>?
        </>
      }
      description={renderProse(attachBodyProse(name, location))}
      cancelLabel="Cancel"
      // Primary rather than destructive: attaching adopts the branch without modifying it.
      confirm={{
        label: "Attach to branch",
        tone: "primary",
        busy: pending,
        onSelect: () => void handleConfirm(),
      }}
    >
      {refusal !== null ? <ConfirmRefusal refusal={refusal} /> : null}
    </Modal>
  )
}
