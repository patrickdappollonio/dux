import {
  FilePlus,
  FolderInput,
  FolderPlus,
  Info,
  Pencil,
  Trash2,
  Upload,
} from "lucide-react"

import {
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuSeparator,
} from "@/components/ui/context-menu"
import { MenuReasonsHead } from "@/components/MenuReason"
import { useMenuReason } from "@/hooks/use-menu-reason"

export function FileTreeContextMenu({
  variant,
  onNewFile,
  onNewFolder,
  onUpload,
  canUpload = false,
  onRename,
  onMove,
  onDelete,
  onInfo,
  writeBlocked = null,
}: {
  variant: "file" | "dir" | "root"
  onNewFile: () => void
  onNewFolder: () => void
  // Invoked synchronously from the click so user activation covers the file picker.
  onUpload?: () => void
  canUpload?: boolean
  onRename: () => void
  onMove: () => void
  onDelete: () => void
  onInfo: () => void
  writeBlocked?: string | null
}) {
  const reason = useMenuReason(writeBlocked)
  const write = {
    disabled: writeBlocked !== null,
    "aria-describedby": reason.describedBy,
  }
  return (
    <ContextMenuContent>
      <MenuReasonsHead reasons={[reason]} />
      <ContextMenuItem {...write} onClick={onNewFile}>
        <FilePlus />
        New File…
      </ContextMenuItem>
      <ContextMenuItem {...write} onClick={onNewFolder}>
        <FolderPlus />
        New Folder…
      </ContextMenuItem>
      {canUpload && onUpload ? (
        <ContextMenuItem {...write} onClick={onUpload}>
          <Upload />
          Upload here…
        </ContextMenuItem>
      ) : null}
      {variant !== "root" && (
        <>
          <ContextMenuSeparator />
          <ContextMenuItem {...write} onClick={onRename}>
            <Pencil />
            Rename…
          </ContextMenuItem>
          <ContextMenuItem {...write} onClick={onMove}>
            <FolderInput />
            Move…
          </ContextMenuItem>
          <ContextMenuItem {...write} onClick={onDelete}>
            <Trash2 />
            Delete…
          </ContextMenuItem>
          <ContextMenuSeparator />
          <ContextMenuItem onClick={onInfo}>
            <Info />
            {variant === "dir" ? "Folder info…" : "File info…"}
          </ContextMenuItem>
        </>
      )}
    </ContextMenuContent>
  )
}
