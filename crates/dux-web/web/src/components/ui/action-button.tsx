import type { ComponentProps, ComponentType } from "react"

import { Button } from "@/components/ui/button"
import { cn } from "@/lib/utils"

/** What a button is for; the look follows from it.
 * - `primary`: the main action of a surface, filled; at most one per cluster.
 * - `standard`: any other real action, outlined.
 * - `quiet`: no border or fill at rest; icon-only controls, and items inside a
 *   toolbar, menu, tab strip or list.
 * - `danger`: a destructive action.
 * - `link`: words that go somewhere, underlined at rest. */
export type ButtonPurpose = "primary" | "standard" | "quiet" | "danger" | "link"
export const BUTTON_PURPOSES = ["primary", "standard", "quiet", "danger", "link"] as const satisfies readonly ButtonPurpose[]

/** Height on a computer: 24, 28, 32 or 36px. On a phone and under a finger every size is 44px. */
export type ButtonSize = "xs" | "sm" | "md" | "lg"
export const BUTTON_SIZES = ["xs", "sm", "md", "lg"] as const satisfies readonly ButtonSize[]

export type ButtonIcon = ComponentType<{ className?: string }>

const VARIANT = {
  primary: "default",
  standard: "outline",
  quiet: "ghost",
  danger: "destructive",
  link: "link",
} as const satisfies Record<ButtonPurpose, string>

const WORDS_SIZE = { xs: "xs", sm: "sm", md: "default", lg: "lg" } as const satisfies Record<ButtonSize, string>
const ICON_SIZE = { xs: "icon-xs", sm: "icon-sm", md: "icon", lg: "icon-lg" } as const satisfies Record<ButtonSize, string>

export const TOUCH_HEIGHT = "max-md:min-h-11 pointer-coarse:min-h-11"
const TOUCH_WIDTH = "max-md:min-w-11 pointer-coarse:min-w-11"
// The words sit on the line they belong to, so the link takes no padding of its own.
const LINK = "px-0 underline hover:decoration-2"

/** The look of `purpose` at `size`, touch floor included, for the family's own pieces. */
export function purposeLook(purpose: ButtonPurpose, size: ButtonSize, iconOnly: boolean) {
  return {
    variant: VARIANT[purpose],
    size: iconOnly ? ICON_SIZE[size] : WORDS_SIZE[size],
    className: cn(TOUCH_HEIGHT, iconOnly && TOUCH_WIDTH, purpose === "link" && LINK),
  }
}

type Passed = Omit<ComponentProps<typeof Button>, "className" | "style" | "children" | "render" | "variant" | "size" | "toggle">

type Words = { iconOnly?: false; icon?: ButtonIcon; purpose: ButtonPurpose }
// An icon-only button says its words to a screen reader only; a link is words.
type IconOnly = { iconOnly: true; icon: ButtonIcon; purpose: Exclude<ButtonPurpose, "link"> }

export type ActionButtonProps = Passed & (Words | IconOnly) & {
  size?: ButtonSize
  /** What the button says: shown, or with `iconOnly` its accessible name. */
  children: string
}

/** The app's button: a screen picks it by purpose and passes words and an icon. */
export function ActionButton({ purpose, size = "md", icon: Icon, iconOnly = false, children, ...props }: ActionButtonProps) {
  const look = purposeLook(purpose, size, iconOnly)
  return (
    <Button {...props} {...look} aria-label={iconOnly ? children : props["aria-label"]}>
      {Icon ? <Icon /> : null}
      {iconOnly ? null : children}
    </Button>
  )
}
