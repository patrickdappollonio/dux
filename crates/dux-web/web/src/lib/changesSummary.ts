// Shared changed-files count summary for off-screen controls (phone count button and desktop reopen button).

import { changesCountFor } from "@/lib/agentVitals"
import { formatRegularCount } from "@/lib/formatRegularCount"
import type { ChangesSlice } from "@/lib/store"

export interface ChangesSummary {
  // Staged plus unstaged files, every status weighted the same.
  count: number
  // Screen-reader count label (e.g. "1 changed file").
  countLabel: string
}

/** Summary for `sessionId`, or null when no agent is in view.
 *  Unloaded, failed, or stale slices report 0 rather than null so the control does not flicker. */
export function changesSummary(
  changes: ChangesSlice | null | undefined,
  sessionId: string,
): ChangesSummary
export function changesSummary(
  changes: ChangesSlice | null | undefined,
  sessionId: string | null | undefined,
): ChangesSummary | null
export function changesSummary(
  changes: ChangesSlice | null | undefined,
  sessionId: string | null | undefined,
): ChangesSummary | null {
  if (!sessionId) return null
  const count = changesCountFor(changes, sessionId) ?? 0
  return {
    count,
    countLabel: formatRegularCount(count, "changed file"),
  }
}
