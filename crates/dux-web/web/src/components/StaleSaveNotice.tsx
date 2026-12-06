import { TriangleAlert } from "lucide-react"
import type { ReactNode } from "react"

import { Notice } from "@/components/Notice"

// Notice for a save refused due to stale state; focuses "Keep editing" because
// reloading discards the user's unsaved edits.
export function StaleSaveNotice({
  message,
  reloadLabel,
  onKeepEditing,
  onReload,
}: {
  message: ReactNode
  reloadLabel: string
  onKeepEditing: () => void
  onReload: () => void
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
        },
        { label: reloadLabel, onSelect: onReload, look: "danger" },
      ]}
    >
      {message}
    </Notice>
  )
}
