import { cn } from "@/lib/utils"

/** The glyph of a terminal, terminal row or agent tab a person closed whose
 * program has not exited yet: the terminal UI's dotted circle, in the
 * detached colour. Hidden from a screen reader, which hears the word Closing
 * beside it. */
export const CLOSING_GLYPH = "◌"

const SIZE = {
  // Matches the pill's 14px provider and terminal icons.
  pill: "size-3.5 text-sm",
  // Matches the list row's 16px terminal icon, set a little lower as the icon is.
  row: "mt-0.5 size-4 text-base",
  // Matches the collapsed rail's 18px icons.
  rail: "size-4.5 text-lg",
} as const

export function ClosingGlyph({ size }: { size: keyof typeof SIZE }) {
  return (
    <span
      aria-hidden
      data-slot="closing-glyph"
      className={cn(
        "inline-flex shrink-0 items-center justify-center leading-none text-dux-detached",
        SIZE[size],
      )}
    >
      {CLOSING_GLYPH}
    </span>
  )
}
