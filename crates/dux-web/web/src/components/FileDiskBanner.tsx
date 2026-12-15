import { CircleAlert, RotateCw, Trash2, X } from "lucide-react"

import { Notice, type NoticeAction } from "@/components/Notice"
import type { DiskState } from "@/lib/editorBuffers"
import { chip, prose, renderProse } from "@/lib/prose"

interface FileDiskBannerProps {
  state: DiskState
  path: string
  dirty: boolean
  onReload: () => void
  onDismiss: () => void
  onCloseTab: () => void
  busy?: boolean
  // The editor opened as a dialog: its dismiss is an outlined button there.
  inDialog?: boolean
}

// In-pane notice when the file on disk diverges from the buffer; renders nothing for "fresh".
export function FileDiskBanner({
  state,
  path,
  dirty,
  onReload,
  onDismiss,
  onCloseTab,
  busy = false,
  inDialog = false,
}: FileDiskBannerProps) {
  if (state === "fresh") return null
  const deleted = state === "deleted"
  const paused = state === "paused"
  const size = inDialog ? ("dialog" as const) : undefined
  const actions: NoticeAction[] = [
    deleted
      ? { label: "Close tab", onSelect: onCloseTab, icon: X, size }
      : { label: "Reload from disk", onSelect: onReload, icon: RotateCw, disabled: busy, size },
    { label: deleted ? "Keep it open" : "Keep mine", onSelect: onDismiss, look: inDialog ? "dialog" : "quiet", size },
  ]
  return (
    <Notice shape="strip" tone="warning" icon={deleted ? Trash2 : CircleAlert} actions={actions}>
      {deleted ? (
        <>
          {renderProse(prose`${chip(path)} was deleted on disk. `)}
          {dirty ? "Your unsaved edits are still here." : "The text here is the last copy the editor read."}
        </>
      ) : paused ? (
        renderProse(
          prose`${chip(path)} changed on disk. A selection is active here, so the reload is paused.`,
        )
      ) : (
        renderProse(prose`${chip(path)} changed on disk, and you have unsaved edits here.`)
      )}
    </Notice>
  )
}
