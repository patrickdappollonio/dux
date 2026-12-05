import { TriangleAlert } from "lucide-react"
import type { ReactNode, Ref } from "react"

import { Notice } from "@/components/Notice"

// Notice for a save refused due to stale state; focuses "Keep editing" because
// reloading discards the user's unsaved edits.
export function StaleSaveNotice({
  message,
  reloadLabel,
  onKeepEditing,
  onReload,
  keepEditingRef,
}: {
  message: ReactNode
  reloadLabel: string
  onKeepEditing: () => void
  onReload: () => void
  keepEditingRef?: Ref<HTMLButtonElement>
}) {
  return (
    <Notice
      // Queried by ListDetailDialog to decide whether focus may stay here.
      data-stale-save=""
      shape="box"
      tone="danger"
      icon={TriangleAlert}
      actions={[
        {
          label: "Keep editing",
          onSelect: onKeepEditing,
          autoFocus: true,
          buttonRef: keepEditingRef,
        },
        { label: reloadLabel, onSelect: onReload, look: "danger" },
      ]}
    >
      {message}
    </Notice>
  )
}
