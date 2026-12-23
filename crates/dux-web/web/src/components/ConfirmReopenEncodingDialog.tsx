import { DialogCallout } from "@/components/DialogCallout"
import { Modal } from "@/components/modal"
import { InlineCode } from "@/components/ui/inline-code"

export interface ReopenEncodingTarget {
  tabId: string
  path: string
  // The WHATWG name to reopen in, and the label the dialog says it by.
  encoding: string
  label: string
}

interface ConfirmReopenEncodingDialogProps {
  target: ReopenEncodingTarget | null
  // True while the tab is still open and dirty; false self-closes the dialog.
  present: boolean
  onClose: () => void
  onConfirm: () => void
}

export function ConfirmReopenEncodingDialog({
  target,
  present,
  onClose,
  onConfirm,
}: ConfirmReopenEncodingDialogProps) {
  const path = target?.path ?? ""
  const label = target?.label ?? ""

  return (
    <Modal
      kind="confirm"
      open={target !== null}
      vanished={!present}
      onClose={onClose}
      title="Discard your edits and reopen?"
      cancelLabel="Keep my edits"
      confirm={{ label: "Discard & reopen", tone: "destructive", onSelect: onConfirm }}
    >
      <DialogCallout kind="destroys">
        Reopening <InlineCode>{path}</InlineCode> as {label} reads it again
        from disk and replaces everything you have typed here. Your edits are
        not saved anywhere and cannot be recovered.
      </DialogCallout>
    </Modal>
  )
}
