import { ErrorLine } from "@/components/ErrorLine"
import type { worktreeFilesNote } from "@/lib/deleteAgent"
import { renderProse } from "@/lib/prose"
import { cn } from "@/lib/utils"

export function WorktreeFilesNote({
  note,
}: {
  note: ReturnType<typeof worktreeFilesNote>
}) {
  if (note === null) return null
  // Not announced: the note stands in the dialog rather than answering a press.
  if (note.tone === "failed")
    return (
      <ErrorLine shape="block" announce="silent">
        {renderProse(note.prose)}
      </ErrorLine>
    )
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
