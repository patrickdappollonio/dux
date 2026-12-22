import { DialogCallout } from "@/components/DialogCallout"
import { Modal } from "@/components/modal"
import { InlineCode } from "@/components/ui/inline-code"

export interface DeleteEntryTarget {
  path: string
  isDir: boolean
}

interface DeleteEntryDialogProps {
  target: DeleteEntryTarget | null
  /** True while a save for this path is in flight, blocking delete so the
   * pending write cannot recreate the file after deletion. */
  blockedBySave?: boolean
  /** The entry has left the tree: the dialog closes itself. */
  vanished?: boolean
  /** Why this page may not write here now (another device drives the row),
   * or null: the dialog's own action is disabled with it. */
  writeBlocked?: string | null
  onClose: () => void
  onConfirm: () => void
}

export function DeleteEntryDialog({
  target,
  blockedBySave = false,
  vanished = false,
  writeBlocked = null,
  onClose,
  onConfirm,
}: DeleteEntryDialogProps) {
  const path = target?.path ?? ""
  const isDir = target?.isDir ?? false

  return (
    <Modal
      kind="confirm"
      open={target !== null}
      vanished={target !== null && vanished}
      onClose={onClose}
      title={
        <>
          Delete <InlineCode>{path}</InlineCode>?
        </>
      }
      cancelLabel="Cancel"
      confirm={{
        label: "Delete",
        tone: "destructive",
        disabledReason:
          writeBlocked ??
          (blockedBySave ? "Wait for the save to finish before deleting it." : null),
        onSelect: onConfirm,
      }}
    >
      {blockedBySave ? (
        <DialogCallout kind="caution">
          <InlineCode>{path}</InlineCode> is currently being
          saved. Wait for the save to finish before deleting it.
        </DialogCallout>
      ) : (
        <DialogCallout kind="destroys">
          {isDir ? (
            <>
              <InlineCode>{path}</InlineCode> and everything
              inside it will be permanently deleted from disk (recursive).
              This cannot be undone.
            </>
          ) : (
            <>
              <InlineCode>{path}</InlineCode> will be permanently
              deleted from disk. This cannot be undone.
            </>
          )}{" "}
          There is no trash on the server.
        </DialogCallout>
      )}
    </Modal>
  )
}
