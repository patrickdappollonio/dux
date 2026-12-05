// What each placement of the shared `⋯` trigger looks like. Kept apart from the
// component so a neighbour that must match its box can import it.

/** Placement of the shared `⋯` trigger; owns its look, box, and touch target
 * (enforced by `ellipsisTypeContract.tsx`). */
export type EllipsisPlacement =
  | "row"
  | "toolbar"
  | "header"
  | "banner"
  | "floating"
  | "tab-pill"

export type PillPlacement = "tab-pill"

export function isPillPlacement(p: EllipsisPlacement): p is PillPlacement {
  return p === "tab-pill"
}

/** Row `⋯` fits: `compact` (sidebar), `slim` (28px phone width; X neighbours are
 * row text and screen edge), and `roomy` (44px phone cluster height). */
export const ROW_BOX = {
  standard: "size-8 shrink-0 max-md:size-10 pointer-coarse:size-10",
  compact: "size-7 shrink-0 max-md:size-10 pointer-coarse:size-10",
  slim: "size-8 shrink-0 pointer-coarse:size-10 max-md:pointer-coarse:w-7",
  roomy:
    "size-8 shrink-0 max-md:size-11 pointer-coarse:size-10 max-md:pointer-coarse:size-11",
} as const
export type RowFit = Exclude<keyof typeof ROW_BOX, "standard">

// A header's one icon-only box, shared by the `⋯` and by every icon-only button
// in a header (`HeaderButton`), which sit side by side and so share a height.
export const HEADER_BOX = "size-8 shrink-0 max-md:size-10 pointer-coarse:size-10"

/** Height token shared by the banner strip, its counter, and adjacent controls
 * so they align flush. */
export const BANNER_STRIP_HEIGHT = "h-9 pointer-coarse:h-10"

// Phone: 32x44 inside the 36px pill (vertical neighbours are strip edges, not tabs).
// Tablet: 20px visual box with `-inset-2.5` pseudo-element reaching a 40px tap area.
const PILL_BOX =
  "relative flex size-5 shrink-0 items-center justify-center rounded text-muted-foreground after:absolute after:-inset-2.5 after:hidden hover:text-foreground max-md:h-8 max-md:w-11 md:pointer-coarse:after:block"
const PILL_REVEAL_CAP = "[--reveal-cap:--spacing(8)] max-md:max-w-none"

export const BOX = {
  toolbar: "shrink-0 max-md:size-10 pointer-coarse:size-10",
  banner: `${BANNER_STRIP_HEIGHT} w-9 rounded-none text-current pointer-coarse:w-10`,
  floating: "size-10 shrink-0 rounded-full",
  "tab-pill": PILL_BOX,
} as const

/** The banner's control box, shared with the banner's previous and next buttons. */
export const BANNER_CONTROL_BOX = BOX.banner

// The reveal wrapper's width cap is the trigger's own width, so a revealed
// slot opens exactly as wide as what it holds. Only a row and a pill reveal.
export const REVEAL_CAP: Record<"row" | PillPlacement, string> = {
  row: "[--reveal-cap:--spacing(10)]",
  "tab-pill": PILL_REVEAL_CAP,
}
