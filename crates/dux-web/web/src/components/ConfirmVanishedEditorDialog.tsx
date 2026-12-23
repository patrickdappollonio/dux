import { DialogCallout } from "@/components/DialogCallout"
import { Modal } from "@/components/modal"
import {
  discardVanishedEditor,
  keepVanishedEditor,
  useDux,
} from "@/lib/store"

export function ConfirmVanishedEditorDialog() {
  const { editorTargetGone } = useDux()
  const isTerminal = editorTargetGone?.kind === "terminal"

  return (
    <Modal
      kind="confirm"
      open={editorTargetGone !== null}
      onClose={keepVanishedEditor}
      // Opened when the root vanishes rather than by user navigation, so skip pushing a history entry.
      historyEntry={false}
      title={
        isTerminal
          ? "That terminal closed while you were editing"
          : "That agent is gone while you were editing"
      }
      cancelLabel="Keep it open"
      confirm={{ label: "Discard & leave", tone: "destructive", onSelect: discardVanishedEditor }}
    >
      <DialogCallout kind="destroys">
        {isTerminal
          ? "The editor was rooted at the directory that terminal started in, and that root went with it, so your unsaved edits can no longer be saved from here."
          : "The editor was rooted at that agent's worktree, and it went with it, so your unsaved edits can no longer be saved from here."}{" "}
        Keep this open if you want to copy the text out first.
      </DialogCallout>
    </Modal>
  )
}
