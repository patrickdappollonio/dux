/** Matches `Button`'s focus ring for non-button controls; requires a 1px border on the element
 * and an unclipped ancestor (otherwise use `INSET_FOCUS_RING`). */
export const FOCUS_RING =
  "outline-none focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50"

/** Unconditional inset ring for a search-targeted row inside an overflow-clipping list;
 * uses a ring rather than a fill to stay distinct from the selected/open row background. */
export const ACTIVE_ROW_RING =
  "inset-ring-3 inset-ring-ring/50 outline-1 -outline-offset-1 outline-ring"

/** Fill-only highlight for a search-targeted row in modal command lists, avoiding a second focus ring. */
export const PICK_ROW = "bg-muted text-foreground"

/** Keyboard focus ring drawn inset for rows inside overflow-clipping lists. */
export const INSET_FOCUS_RING =
  "outline-none focus-visible:rounded-md focus-visible:inset-ring-3 focus-visible:inset-ring-ring/50 focus-visible:outline-1 focus-visible:-outline-offset-1 focus-visible:outline-ring"
