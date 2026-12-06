import type * as React from "react"
import { Ellipsis } from "lucide-react"

import { Spinner } from "@/components/Spinner"
import { purposeLook } from "@/components/ui/action-button"
import { Button } from "@/components/ui/button"
import { DropdownMenuTrigger } from "@/components/ui/dropdown-menu"
import {
  ALWAYS_REVEALED_ON_PHONE,
  HOVER_REVEAL,
  REVEALED_ON_ANY_FOCUS,
} from "@/lib/hoverReveal"
import { cn } from "@/lib/utils"

import {
  BOX,
  HEADER_BOX,
  isPillPlacement,
  REVEAL_CAP,
  ROW_BOX,
  type PillPlacement,
  type RowFit,
} from "./ellipsisPlacements"

type TriggerProps = Omit<
  React.ComponentProps<typeof DropdownMenuTrigger>,
  "render" | "className" | "style" | "children"
>

type Reveal = "hover" | "hover-or-focus"

type Placement =
  | { placement: "row"; reveal?: Reveal; fit?: RowFit }
  | { placement: PillPlacement; reveal?: Reveal }
  | { placement: "header"; phoneOnly?: boolean }
  | { placement: "toolbar" | "banner" | "floating" }

// A union member that does not name a key still has to refuse it, or a caller
// could pass it to a placement that has no such choice.
type Refused<T> = T extends unknown
  ? T & { [K in Exclude<"reveal" | "fit" | "phoneOnly", keyof T>]?: never }
  : never

/**
 * Shared `⋯` trigger for a `DropdownMenu` (may sit inside a tooltip).
 *
 * @param reveal Requires a `REVEAL_ROW` ancestor; `"hover"` ignores mouse focus so menu close does not strand it open.
 * @param busy Disables activation, shows a spinner, and keeps a hover-revealed trigger visible.
 */
export function EllipsisMenuTrigger({
  busy = false,
  "aria-label": ariaLabel,
  onClick,
  ...rest
}: TriggerProps &
  Refused<Placement> & {
    busy?: boolean
    "aria-label": string
  }) {
  const { placement, reveal, fit, phoneOnly, ...props } = rest as typeof rest & {
    reveal?: Reveal
    fit?: RowFit
    phoneOnly?: boolean
  }
  const pill = isPillPlacement(placement)
  const iconClass = pill ? "size-3.5" : undefined
  const handleClick = pill
    ? (e: React.MouseEvent<HTMLElement>) => {
        // The pill's own click selects the tab; this one only opens the menu.
        e.stopPropagation()
        ;(onClick as ((ev: React.MouseEvent<HTMLElement>) => void) | undefined)?.(e)
      }
    : onClick
  const icon = busy ? (
    <Spinner kind="ring" size={pill ? "sm" : "md"} />
  ) : (
    <Ellipsis className={iconClass} />
  )
  // The family's purpose and size; each placement owns its box and touch size,
  // but a toolbar's, which is the family's own, as its neighbours there are.
  const look = purposeLook(
    placement === "header" ? "standard" : "quiet",
    placement === "toolbar" ? "sm" : "md",
    true,
  )
  const box = pill
    ? BOX[placement]
    : placement === "row"
      ? ROW_BOX[fit ?? "standard"]
      : placement === "header"
        ? cn(HEADER_BOX, phoneOnly && "md:hidden")
        : placement === "toolbar"
          ? look.className
          : BOX[placement]
  const trigger = (
    <DropdownMenuTrigger
      {...props}
      onClick={handleClick}
      disabled={busy || props.disabled}
      aria-busy={busy || undefined}
      aria-label={ariaLabel}
      render={
        pill ? (
          <button type="button" className={box} />
        ) : (
          <Button variant={look.variant} size={look.size} className={box} />
        )
      }
    >
      {icon}
    </DropdownMenuTrigger>
  )
  if (!reveal || !(pill || placement === "row")) return trigger
  return (
    <div
      className={cn(
        HOVER_REVEAL,
        REVEAL_CAP[placement],
        "has-[[aria-busy=true]]:max-w-(--reveal-cap) has-[[aria-busy=true]]:opacity-100",
        reveal === "hover-or-focus" && REVEALED_ON_ANY_FOCUS,
        !pill && ALWAYS_REVEALED_ON_PHONE,
      )}
    >
      {trigger}
    </div>
  )
}
