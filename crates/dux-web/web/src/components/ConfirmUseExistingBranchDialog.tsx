import { ErrorLine } from "@/components/ErrorLine"
import { Modal } from "@/components/modal"
import { InlineCode } from "@/components/ui/inline-code"
import { useAttachedOverride } from "@/hooks/use-attached-override"
import {
  closeExistingBranch,
  confirmCreateWithExistingBranch,
  useDux,
} from "@/lib/store"

export function ConfirmUseExistingBranchDialog() {
  const { existingBranchTarget } = useDux()
  const name = existingBranchTarget?.name ?? ""
  const where =
    existingBranchTarget?.location === "remote"
      ? "on the remote (origin)"
      : "locally"
  const { pending, refusal, confirmChange } = useAttachedOverride(
    existingBranchTarget !== null,
    existingBranchTarget && `${existingBranchTarget.projectId}/${existingBranchTarget.name}`,
  )

  async function handleConfirm() {
    if (await confirmChange(() => confirmCreateWithExistingBranch())) closeExistingBranch()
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
      description={
        <>
          A branch named <InlineCode>{name}</InlineCode> already exists{" "}
          {where}. Creating this agent
          will attach to that branch and adopt its history, not start a fresh
          branch. Continue, or cancel and pick a different name.
        </>
      }
      cancelLabel="Cancel"
      // Primary rather than destructive: attaching adopts the branch without modifying it.
      confirm={{
        label: "Attach to branch",
        tone: "primary",
        busy: pending,
        onSelect: () => void handleConfirm(),
      }}
    >
      {refusal !== null ? <ErrorLine announce="silent">{refusal}</ErrorLine> : null}
    </Modal>
  )
}
