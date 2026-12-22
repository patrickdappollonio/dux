import { DialogCallout } from "@/components/DialogCallout"
import { Modal } from "@/components/modal"
import { InlineCode } from "@/components/ui/inline-code"

export interface ReloadFileTarget {
  tabId: string
  path: string
}

interface ConfirmReloadFileDialogProps {
  target: ReloadFileTarget | null
  // True while the buffer is still both dirty and stale; false self-closes the dialog.
  present: boolean
  onClose: () => void
  onConfirm: () => void
}

export function ConfirmReloadFileDialog({
  target,
  present,
  onClose,
  onConfirm,
}: ConfirmReloadFileDialogProps) {
  const path = target?.path ?? ""

  return (
    <Modal
      kind="confirm"
      open={target !== null}
      vanished={!present}
      onClose={onClose}
      title="Discard your edits and reload?"
      cancelLabel="Keep my edits"
      confirm={{ label: "Discard & reload", tone: "destructive", onSelect: onConfirm }}
    >
      <p className="text-sm">
        <InlineCode>{path}</InlineCode> changed on disk.
      </p>
      <DialogCallout kind="destroys">
        Reloading replaces everything you have typed here with the file as it
        is now. Your edits are not saved anywhere and cannot be recovered.
      </DialogCallout>
    </Modal>
  )
}
