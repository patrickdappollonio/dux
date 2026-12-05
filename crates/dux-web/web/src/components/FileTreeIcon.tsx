import {
  File,
  FileArchive,
  FileCode,
  FileImage,
  FileJson,
  FileLock,
  FileText,
  Folder,
  FolderOpen,
  FolderX,
  type LucideIcon,
} from "lucide-react"

import type { FileIconKind } from "@/lib/fileIcons"
import { cn } from "@/lib/utils"

const ICONS: Record<FileIconKind, LucideIcon> = {
  folder: Folder,
  "folder-open": FolderOpen,
  "folder-empty": FolderX,
  code: FileCode,
  image: FileImage,
  config: FileJson,
  markdown: FileText,
  text: FileText,
  lock: FileLock,
  binary: FileArchive,
  file: File,
}

export function FileTreeIcon({
  kind,
  className,
}: {
  kind: FileIconKind
  className?: string
}) {
  const Icon = ICONS[kind]
  return (
    <Icon
      className={cn("size-3.5 shrink-0 text-muted-foreground", className)}
    />
  )
}
