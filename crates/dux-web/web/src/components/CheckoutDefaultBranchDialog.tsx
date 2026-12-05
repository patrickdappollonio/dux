import { Modal } from "@/components/modal"
import { checkoutDefaultBranchProse } from "@/lib/checkoutDefaultBranch"
import { renderProse } from "@/lib/prose"
import {
  checkoutDefaultBranch,
  closeCheckoutDefaultBranch,
  useDux,
} from "@/lib/store"

// Server resolves the default branch, so the dialog copy omits the branch name.
export function CheckoutDefaultBranchDialog() {
  const { checkoutDefaultBranchTarget, spine } = useDux()

  const project = spine?.projects.find(
    (p) => p.id === checkoutDefaultBranchTarget,
  )
  const name = project?.name ?? "this project"

  function handleConfirm() {
    if (!checkoutDefaultBranchTarget) return
    checkoutDefaultBranch(checkoutDefaultBranchTarget)
    closeCheckoutDefaultBranch()
  }

  return (
    <Modal
      kind="confirm"
      open={checkoutDefaultBranchTarget !== null}
      vanished={project === undefined}
      onClose={closeCheckoutDefaultBranch}
      title="Check out default branch?"
      description={renderProse(
        checkoutDefaultBranchProse(name, project?.leading_branch ?? null),
      )}
      cancelLabel="Cancel"
      confirm={{ label: "Check out default branch", tone: "primary", onSelect: handleConfirm }}
    />
  )
}
