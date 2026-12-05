import { foldForDivider, type ComputerLayout } from "@/lib/layoutModel"

// The smallest share either part keeps in the split before a drag folds it.
export const STACK_PART_MIN_PERCENT = 15

// Applied to the inactive part's pane box (not its strip) in desktop split.
export const NOT_TYPING_CLASS = "grayscale opacity-80"

/** Returns the agent panel's height percentage for `layout` (0–100). */
export function panelSizes(
  layout: ComputerLayout,
  hasDock: boolean,
  splitPercent: number,
  px: { group: number; agentHeader: number; dockHeader: number },
): { agent: number } {
  if (!hasDock) return { agent: 100 }
  const share = (headerPx: number) =>
    px.group > 0 ? Math.min(100, (headerPx / px.group) * 100) : 0
  switch (layout) {
    case "split":
      return { agent: splitPercent }
    case "agent":
      return { agent: 100 - share(px.dockHeader) }
    case "terminal":
      return { agent: share(px.agentHeader) }
  }
}

/** Maps a split divider release to a fold or a new persisted share; folds
 * are not persisted so restoring a split does not immediately re-fold. */
export function dividerRelease(
  agentShare: number,
  dockShare: number,
): { fold: Exclude<ComputerLayout, "split"> } | { persist: number } {
  const fold = foldForDivider({
    agentShare,
    dockShare,
    agentMin: STACK_PART_MIN_PERCENT,
    dockMin: STACK_PART_MIN_PERCENT,
  })
  return fold === null ? { persist: agentShare } : { fold }
}
