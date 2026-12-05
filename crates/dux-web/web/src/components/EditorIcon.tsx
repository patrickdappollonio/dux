import { SquareCode } from "lucide-react"

import { EDITOR_ICON_PATHS } from "@/lib/editorIcons"
import { cn } from "@/lib/utils"

// Brand glyph keyed by the dux-core editor config key.
export function EditorIcon({
  editorKey,
  className,
}: {
  editorKey: string
  className?: string
}) {
  const path = EDITOR_ICON_PATHS[editorKey]
  if (!path) return <SquareCode className={className} />
  return (
    <svg
      viewBox="0 0 24 24"
      fill="currentColor"
      aria-hidden="true"
      className={cn("size-4", className)}
    >
      <path d={path} />
    </svg>
  )
}
