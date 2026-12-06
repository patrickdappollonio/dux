import type { ComponentProps, ComponentType } from "react"

import { Button, buttonVariants } from "@/components/ui/button"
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

export type ButtonIcon = ComponentType<{ className?: string; "data-icon"?: string }>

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
// The words sit on the line they belong to, so the link takes no height, border or padding of its own.
const LINK = "h-auto border-0 px-0 leading-[inherit] underline hover:decoration-2"

/** The look of `purpose` at `size`, touch floor included, for the family's own pieces. */
export function purposeLook(purpose: ButtonPurpose, size: ButtonSize, iconOnly: boolean) {
  return {
    variant: VARIANT[purpose],
    size: iconOnly ? ICON_SIZE[size] : WORDS_SIZE[size],
    className: cn(TOUCH_HEIGHT, iconOnly && TOUCH_WIDTH, purpose === "link" && LINK),
  }
}

type Passed = Omit<ComponentProps<typeof Button>, "className" | "style" | "children" | "render" | "variant" | "size" | "toggle">

/** Where a quiet button with words sits, which is what makes it read as an action. */
export type QuietPlace = "toolbar" | "menu" | "tabStrip" | "list" | "controlStrip"
export const QUIET_PLACES = ["toolbar", "menu", "tabStrip", "list", "controlStrip"] as const satisfies readonly QuietPlace[]

type WordsBase = { iconOnly?: false; icon?: ButtonIcon; href?: undefined; newTab?: undefined }
type QuietWords = WordsBase & { purpose: "quiet"; quietIn: QuietPlace }
type OtherWords = WordsBase & { purpose: Exclude<ButtonPurpose, "link" | "quiet">; quietIn?: undefined }
// A link is words, and an address makes it a real link.
type Link = { iconOnly?: false; icon?: ButtonIcon; purpose: "link"; href?: string; newTab?: boolean; quietIn?: undefined }
// An icon-only button says its words to a screen reader only.
type IconOnly = { iconOnly: true; icon: ButtonIcon; purpose: Exclude<ButtonPurpose, "link">; href?: undefined; newTab?: undefined; quietIn?: undefined }
type Words = QuietWords | OtherWords

export type ActionButtonProps = Passed & (Words | Link | IconOnly) & {
  size?: ButtonSize
  /** What the button says: shown, or with `iconOnly` its accessible name. */
  children: string
}

/** The app's button: a screen picks it by purpose and passes words and an icon. */
export function ActionButton({ purpose, size = "md", icon: Icon, iconOnly = false, quietIn: _quietIn, children, href, newTab = false, disabled = false, ...props }: ActionButtonProps) {
  const look = purposeLook(purpose, size, iconOnly)
  const icon = Icon ? <Icon data-icon="inline-start" /> : null
  if (purpose === "link" && href !== undefined) {
    const anchor = props as ComponentProps<"a">
    return (
      <a
        {...anchor}
        data-slot="button"
        href={href}
        target={newTab ? "_blank" : undefined}
        rel={newTab ? "noopener noreferrer" : undefined}
        aria-disabled={disabled || undefined}
        onClick={(event) => {
          if (disabled) {
            event.preventDefault()
            return
          }
          anchor.onClick?.(event)
        }}
        className={cn(buttonVariants({ variant: look.variant, size: look.size }), look.className)}
      >
        {icon}
        {children}
      </a>
    )
  }
  return (
    <Button {...props} {...look} disabled={disabled} aria-label={iconOnly ? children : props["aria-label"]}>
      {icon}
      {iconOnly ? null : children}
    </Button>
  )
}
