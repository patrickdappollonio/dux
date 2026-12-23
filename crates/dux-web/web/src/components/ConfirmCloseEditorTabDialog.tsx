import { DialogCallout } from "@/components/DialogCallout"
import { Modal } from "@/components/modal"
import { InlineCode } from "@/components/ui/inline-code"
import { closeEditorCloseTab, editorCloseTab, useDux } from "@/lib/store"
import { rootKey } from "@/lib/editorRoot"

export function ConfirmCloseEditorTabDialog() {
  const { editorCloseTabTarget, editorTabs } = useDux()

  const tabsState = editorCloseTabTarget
    ? editorTabs[rootKey(editorCloseTabTarget.root)]
    : undefined
  const tab = tabsState?.tabs.find((t) => t.id === editorCloseTabTarget?.tabId)
  // Treat a tab saved elsewhere as vanished so the discard prompt self-closes.
  const present = tab !== undefined && tab.dirty

  const path = tab?.path ?? ""

  function handleConfirm() {
    if (!editorCloseTabTarget) return
    editorCloseTab(editorCloseTabTarget.root, editorCloseTabTarget.tabId)
    closeEditorCloseTab()
  }

  return (
    <Modal
      kind="confirm"
      open={editorCloseTabTarget !== null}
      vanished={!present}
      onClose={closeEditorCloseTab}
      title="Discard unsaved changes?"
      cancelLabel="Keep editing"
      confirm={{ label: "Discard & close", tone: "destructive", onSelect: handleConfirm }}
    >
      <DialogCallout kind="destroys">
        Your edits to <InlineCode>{path}</InlineCode> haven&rsquo;t
        been saved. They will be lost.
      </DialogCallout>
    </Modal>
  )
}
