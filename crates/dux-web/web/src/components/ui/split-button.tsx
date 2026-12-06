import { ChevronDown } from "lucide-react"
import type { ReactNode } from "react"

import {
  KEEPS_FOCUS,
  loadingLead,
  purposeLook,
  TOUCH_HEIGHT,
  type ButtonIcon,
  type ButtonPurpose,
  type ButtonSize,
} from "@/components/ui/action-button"
import { Button } from "@/components/ui/button"
import { ButtonGroup, ButtonGroupSeparator } from "@/components/ui/button-group"
import { DropdownMenu, DropdownMenuTrigger } from "@/components/ui/dropdown-menu"
import { cn } from "@/lib/utils"

export type SplitButtonPurpose = Extract<ButtonPurpose, "primary" | "standard">

// One step wider than the size is tall, so the arrow reads as part of the button.
const ARROW_WIDTH = { xs: "w-7", sm: "w-8", md: "w-9", lg: "w-10", xl: "w-11" } as const satisfies Record<ButtonSize, string>
const ARROW = "px-0 [&[data-popup-open]>svg]:rotate-180"
// `xl` is a finger's size already; under a finger the arrow is a finger tall
// and, as `xl`'s, one step wider.
const ARROW_TOUCH = cn(TOUCH_HEIGHT, "max-md:w-11 pointer-coarse:w-11")

export interface SplitButtonProps {
  purpose: SplitButtonPurpose
  size?: ButtonSize
  icon?: ButtonIcon
  /** The main action's words. */
  children: string
  onClick: () => void
  /** What the arrow half says to a screen reader, such as "More ways to start". */
  menuLabel: string
  /** The further choices: a `DropdownMenuContent`. */
  menu: ReactNode
  /** `fill` stretches the main half across what holds the button. */
  width?: "fit" | "fill"
  /** Both halves are disabled and the arrow opens nothing. */
  disabled?: boolean
  /** The main half shows ActionButton's loading state and the arrow opens nothing. */
  loading?: boolean
}

/** A main action joined to an arrow that opens a menu of further choices. */
export function SplitButton({
  purpose,
  size = "md",
  icon: Icon,
  children,
  onClick,
  menuLabel,
  menu,
  width = "fit",
  disabled = false,
  loading,
}: SplitButtonProps) {
  const fill = width === "fill"
  const main = purposeLook(purpose, size, false)
  const lead = loadingLead(size, Icon, false, loading)
  const busy = loading === true
  return (
    <ButtonGroup className={cn(fill && "w-full")}>
      <Button
        variant={main.variant}
        size={main.size}
        className={cn(main.className, busy && KEEPS_FOCUS, fill && "min-w-0 flex-1")}
        disabled={disabled || busy}
        focusableWhenDisabled={busy || undefined}
        aria-busy={busy || undefined}
        onClick={onClick}
      >
        {lead}
        {children}
      </Button>
      <ButtonGroupSeparator aria-hidden className={cn(purpose === "primary" && "bg-primary-foreground/20")} />
      <DropdownMenu>
        <DropdownMenuTrigger
          disabled={disabled || busy}
          render={
            <Button
              variant={main.variant}
              size={main.size}
              aria-label={menuLabel}
              className={cn(main.className, ARROW_WIDTH[size], ARROW, size !== "xl" && ARROW_TOUCH)}
            >
              <ChevronDown className="transition-transform motion-reduce:transition-none" />
            </Button>
          }
        />
        {menu}
      </DropdownMenu>
    </ButtonGroup>
  )
}
