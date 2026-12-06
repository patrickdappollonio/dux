import type * as React from "react"

import { purposeLook } from "@/components/ui/action-button"
import { Button } from "@/components/ui/button"
import { cn } from "@/lib/utils"

import { HEADER_BOX } from "./ellipsisPlacements"

// Shared button for pane, bar, and form headers; style and layout are fixed by
// named props and enforced across headers by `headerButtonGuard.test.ts`.

/** The gap between the buttons of one header: the misclick spacing between
 * adjacent controls. A header lays its buttons out in a row wearing this. */
export const HEADER_BUTTON_ROW = "flex shrink-0 items-center gap-2"

// Breakpoints where the label collapses to sr-only and the button takes the
// square `HEADER_BOX` width (kept in step by `HeaderButton.test.tsx`).
const WORDS = {
  always: { span: undefined, button: undefined },
  wide: {
    span: "max-xl:sr-only",
    button: "max-xl:w-8 max-xl:px-0 pointer-coarse:max-xl:w-10 max-md:w-10",
  },
  computer: {
    span: "max-md:sr-only",
    button: "max-md:w-10 max-md:px-0",
  },
} as const

export type HeaderButtonWords = keyof typeof WORDS

const HIDE = { phone: "max-md:hidden" } as const

const TONE = { warning: "text-dux-warning" } as const

type HeaderButtonBase = Omit<
  React.ComponentProps<typeof Button>,
  "variant" | "size" | "children" | "toggle" | "className" | "style" | "aria-label"
> & {
  icon: React.ReactNode
  /** Where the word is shown; `always` unless named. */
  words?: HeaderButtonWords
  /** Where the button is not shown at all. */
  hide?: keyof typeof HIDE
  /** The button's tone; neutral unless named. */
  tone?: keyof typeof TONE
  /** The header's one filled primary action (Save), beside its outline peers. */
  primary?: boolean
  /** A two-state control that says which way it is set. */
  toggle?: boolean
}

// Requires a visible `label`, an `aria-label`, or both so icon-only buttons stay named.
type HeaderButtonName =
  | { label: string; "aria-label"?: string }
  | { label?: string; "aria-label": string }

export type HeaderButtonProps = HeaderButtonBase & HeaderButtonName

export function HeaderButton({
  icon,
  label,
  words = "always",
  hide,
  tone,
  primary = false,
  toggle = false,
  ...props
}: HeaderButtonProps) {
  const labelled = label !== undefined && label !== ""
  // The family's purpose and size; the header owns its 40px touch box, which
  // it shares with the header's `⋯`.
  const look = purposeLook(primary ? "primary" : "standard", "md", !labelled)
  return (
    <Button
      {...props}
      variant={look.variant}
      size={look.size}
      toggle={toggle}
      className={cn(
        labelled ? "h-8 shrink-0 max-md:h-10 pointer-coarse:h-10" : HEADER_BOX,
        labelled && WORDS[words].button,
        hide && HIDE[hide],
        tone && TONE[tone],
      )}
    >
      {icon}
      {/* Tabular figures, so a count in the word does not move the button as it
        * changes. */}
      {labelled ? (
        <span className={cn("tabular-nums", WORDS[words].span)}>{label}</span>
      ) : null}
    </Button>
  )
}

/** Hides a folded header control while keeping it laid out to measure (anchored
 * right so it does not overflow the row). Wrap any tooltip or hint trigger inside. */
export function FoldedAway({
  folded,
  children,
}: {
  folded: boolean
  children: React.ReactNode
}) {
  return (
    <span className={folded ? "invisible absolute right-0" : "contents"}>{children}</span>
  )
}
