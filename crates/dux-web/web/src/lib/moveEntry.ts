import { moveTarget, parentDir } from "@/lib/fileTreeOps"
import { movedMessage } from "@/lib/editorMutations"
import { errorNotice } from "@/lib/jsonRequest"
import type { Notice } from "@/lib/notify"

export interface MoveEntryDeps {
  rename: (from: string, to: string) => Promise<void>
  clearTarget: () => void
  retargetTabs: (from: string, to: string) => void
  revalidateDirs: (dirs: string[]) => void
  refreshSearchIndex: () => Promise<void>
  reportSuccess: (message: string) => void
  reportError: (message: Notice) => void
}

// Resolves (never rejects) only after search reindexing finishes; the dialog's busy state keys off it.
export function performMove(
  from: string,
  destDir: string,
  deps: MoveEntryDeps,
): Promise<void> {
  const to = moveTarget(from, destDir)
  return deps
    .rename(from, to)
    .then(() => {
      deps.clearTarget()
      // Confirm before refetches so a failed revalidation does not hide a landed move.
      deps.reportSuccess(movedMessage(from, destDir))
      deps.retargetTabs(from, to)
      // File tree caches directories independently, so revalidate both source and destination.
      deps.revalidateDirs([parentDir(from), parentDir(to)])
      return deps.refreshSearchIndex()
    })
    .catch((e: unknown) => {
      deps.reportError(errorNotice(e, "could not move"))
    })
}
