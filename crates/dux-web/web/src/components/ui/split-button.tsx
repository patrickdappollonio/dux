import { ChevronDown } from "lucide-react"
import type { ReactNode } from "react"

import {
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
const ARROW_WIDTH = { xs: "w-7", sm: "w-8", md: "w-9", lg: "w-10" } as const satisfies Record<ButtonSize, string>
const ARROW = "px-0 max-md:min-h-11 max-md:w-11 pointer-coarse:min-h-11 pointer-coarse:w-11 [&[data-popup-open]>svg]:rotate-180"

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
}: SplitButtonProps) {
  const fill = width === "fill"
  const main = purposeLook(purpose, size, false)
  return (
    <ButtonGroup className={cn(fill && "w-full")}>
      <Button
        variant={main.variant}
        size={main.size}
        className={cn(fill && "min-w-0 flex-1", TOUCH_HEIGHT)}
        disabled={disabled}
        onClick={onClick}
      >
        {Icon ? <Icon data-icon="inline-start" /> : null}
        {children}
      </Button>
      <ButtonGroupSeparator className={cn(purpose === "primary" && "bg-primary-foreground/20")} />
      <DropdownMenu>
        <DropdownMenuTrigger
          disabled={disabled}
          render={
            <Button
              variant={main.variant}
              size={main.size}
              aria-label={menuLabel}
              className={`${ARROW_WIDTH[size]} ${ARROW}`}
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
