import {
  AlertIcon,
  DiffAddedIcon,
  DiffModifiedIcon,
  DiffRemovedIcon,
  DiffRenamedIcon,
  FileIcon,
} from "@primer/octicons-react"

import { fileStatusMeta, type FileStatusKind } from "@/lib/changedFiles"
import { cn } from "@/lib/utils"
import { SimpleTooltip } from "@/components/SimpleTooltip"

const ICONS: Record<FileStatusKind, typeof DiffAddedIcon> = {
  modified: DiffModifiedIcon,
  added: DiffAddedIcon,
  deleted: DiffRemovedIcon,
  renamed: DiffRenamedIcon,
  copied: DiffRenamedIcon,
  conflict: AlertIcon,
  "type-changed": DiffModifiedIcon,
  untracked: DiffAddedIcon,
  other: FileIcon,
}

const COLORS: Record<FileStatusKind, string> = {
  modified: "text-dux-git-modified",
  added: "text-dux-added",
  deleted: "text-dux-deleted",
  renamed: "text-dux-info",
  copied: "text-dux-info",
  conflict: "text-dux-warning",
  "type-changed": "text-dux-git-modified",
  untracked: "text-dux-added",
  other: "text-muted-foreground",
}

// Set `tooltip={false}` when a parent slot owns the hover target (e.g. stacked under a checkbox).
export function FileStatusIcon({
  status,
  label: labelOverride,
  tooltip = true,
}: {
  status: string
  label?: string
  tooltip?: boolean
}) {
  const { kind, label: defaultLabel } = fileStatusMeta(status)
  const label = labelOverride ?? defaultLabel
  const Icon = ICONS[kind]
  const glyph = (
    <span
      role="img"
      aria-label={label}
      className={cn("inline-flex shrink-0", COLORS[kind])}
    >
      <Icon size={14} />
    </span>
  )
  if (!tooltip) return glyph
  return <SimpleTooltip content={label}>{glyph}</SimpleTooltip>
}
