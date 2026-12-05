import { Modal } from "@/components/modal/Modal"
import { renderProse, type Prose } from "@/lib/prose"
import { unsavedChangesLabel } from "@/lib/unsavedChanges"

// `holder` starts the sentence (e.g. "The macros have"); `leaves` names what
// discarding leaves unchanged.
export function ConfirmDiscardEditsDialog({
  open,
  holder,
  changes,
  leaves,
  onKeep,
  finalFocus,
  onDiscard,
}: {
  open: boolean
  holder: string
  changes: number
  leaves: Prose
  onKeep: () => void
  finalFocus?: () => HTMLElement | boolean
  onDiscard: () => void
}) {
  return (
    <Modal
      kind="confirm"
      open={open}
      onClose={onKeep}
      title="Discard unsaved changes?"
      description={
        <>
          {holder} {unsavedChangesLabel(changes)}. Discarding {changes === 1 ? "it" : "them"}{" "}
          leaves{" "}
          {renderProse(leaves)} as it was.
        </>
      }
      cancelLabel="Keep editing"
      confirm={{ label: "Discard changes", tone: "destructive", onSelect: onDiscard }}
      finalFocus={finalFocus}
    />
  )
}
