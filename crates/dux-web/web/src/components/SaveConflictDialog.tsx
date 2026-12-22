import { DialogCallout } from "@/components/DialogCallout"
import { Modal } from "@/components/modal"
import { InlineCode } from "@/components/ui/inline-code"
import type { SaveEncoding } from "@/lib/editorEncoding"

export interface SaveConflictTarget {
  tabId: string
  path: string
  // Snapshot of the refused save's text so Overwrite sends what the user saved,
  // not a later draft.
  body: string
  // Encoding snapshot of the refused save.
  encoding: SaveEncoding
  deleted: boolean
}

interface SaveConflictDialogProps {
  target: SaveConflictTarget | null
  onOverwrite: () => void
  onReload: () => void
  onClose: () => void
  // In-flight file operation (lib/editorLane.ts); disables both Overwrite and Reload.
  busy?: boolean
  // Why this page may not write here now (another device drives the row), or
  // null. Overwriting writes to disk; reloading only discards the buffer.
  writeBlocked?: string | null
}

// Modal (not an auto-dismissing toast) for a save refused due to disk conflict
// or deletion, because both resolution choices discard edits.
export function SaveConflictDialog({
  target,
  onOverwrite,
  onReload,
  onClose,
  busy = false,
  writeBlocked = null,
}: SaveConflictDialogProps) {
  const path = target?.path ?? ""
  const deleted = target?.deleted ?? false

  const busyReason = busy
    ? "Another action on this file is still running. Wait for it to finish."
    : null
  return (
    <Modal
      kind="confirm"
      open={target !== null}
      onClose={onClose}
      // Raised by the server refusing a save, not by a click, so it takes no
      // history entry for the browser's Back.
      historyEntry={false}
      title={deleted ? "That file is gone" : "The file changed on disk"}
      cancelLabel="Cancel"
      alternative={
        deleted
          ? undefined
          : {
              label: "Reload from disk",
              tone: "plain",
              disabledReason: busyReason,
              onSelect: onReload,
            }
      }
      confirm={{
        label: deleted ? "Write it back" : "Overwrite",
        tone: "destructive",
        disabledReason: writeBlocked ?? busyReason,
        onSelect: onOverwrite,
      }}
    >
      {deleted ? (
        <>
          <p className="text-sm">
            <InlineCode>{path}</InlineCode> was deleted
            after you opened it, so nothing was saved.
          </p>
          {/* Writing it back makes a new file and cancelling keeps the text:
            * nothing is lost, so it is a caution. */}
          <DialogCallout kind="caution">
            You can write your version back as a new file at the same path,
            or cancel and keep the text here.
          </DialogCallout>
        </>
      ) : (
        <>
          <p className="text-sm">
            <InlineCode>{path}</InlineCode> changed after
            you opened it, so nothing was saved.
          </p>
          <DialogCallout kind="destroys">
            Saving anyway replaces whatever is on disk now; reloading
            replaces what you typed.
          </DialogCallout>
        </>
      )}
    </Modal>
  )
}
