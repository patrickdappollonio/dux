import type { worktreeFilesNote } from "@/lib/deleteAgent"
import { renderProse } from "@/lib/prose"
import { cn } from "@/lib/utils"

export function WorktreeFilesNote({
  note,
}: {
  note: ReturnType<typeof worktreeFilesNote>
}) {
  if (note === null) return null
  return (
    <p
      className={cn(
        "text-sm",
        note.tone === "quiet" ? "text-muted-foreground" : "text-destructive",
      )}
    >
      {renderProse(note.prose)}
    </p>
  )
}
