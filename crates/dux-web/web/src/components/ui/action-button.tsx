import type { ComponentProps, ComponentType } from "react"

import { Button, buttonVariants } from "@/components/ui/button"
import { cn } from "@/lib/utils"

/** What a button is for; the look follows from it.
 * - `primary`: the main action of a surface, filled; at most one per cluster.
 * - `standard`: any other real action, outlined.
 * - `quiet`: no border or fill at rest; icon-only controls, and items inside a
 *   toolbar, menu, tab strip, list or control strip.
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

/** The look of a button purpose at `size`, touch floor included, for the family's own pieces. */
export function purposeLook(purpose: Exclude<ButtonPurpose, "link">, size: ButtonSize, iconOnly: boolean) {
  return {
    variant: VARIANT[purpose],
    size: iconOnly ? ICON_SIZE[size] : WORDS_SIZE[size],
    className: cn(
      TOUCH_HEIGHT,
      iconOnly && TOUCH_WIDTH,
      // A fill stops inside its transparent border unless it paints the border
      // box, and would sit 2px shorter than an outlined button beside it.
      FILLED.includes(purpose) && "bg-clip-border",
    ),
  }
}

const FILLED: readonly ButtonPurpose[] = ["primary", "danger"]

/** Whether a link runs inside a line of text or stands alone on its own row. */
export type LinkPlacement = "text" | "standalone"
export const LINK_PLACEMENTS = ["text", "standalone"] as const satisfies readonly LinkPlacement[]

const LINK =
  "border-0 bg-clip-padding text-primary underline underline-offset-4 leading-[inherit] transition-colors select-none hover:decoration-2 [&_svg]:pointer-events-none [&_svg]:shrink-0 [&_svg:not([class*='size-'])]:size-4"
const LINK_TEXT = cn(
  LINK,
  "inline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring",
)

function linkLook(linkIn: LinkPlacement, size: ButtonSize) {
  if (linkIn === "text") {
    return { variant: "link" as const, className: LINK_TEXT }
  }
  return {
    variant: "link" as const,
    className: cn(
      buttonVariants({ variant: "link", size: WORDS_SIZE[size] }),
      LINK,
      TOUCH_HEIGHT,
      "inline-flex items-center justify-center gap-1 rounded-md",
    ),
  }
}

/** Where a quiet button with words sits, which is what makes it read as an action. The
 * place already groups controls, so the words need no border to be seen as one. */
export type QuietPlace = "toolbar" | "menu" | "tabStrip" | "list" | "controlStrip"
export const QUIET_PLACES = ["toolbar", "menu", "tabStrip", "list", "controlStrip"] as const satisfies readonly QuietPlace[]

type Passed = Omit<ComponentProps<typeof Button>, "className" | "style" | "children" | "render" | "variant" | "size" | "toggle">
type AnchorPassed = Omit<ComponentProps<"a">, "className" | "style" | "children" | "href" | "target" | "rel">

type Shared = { size?: ButtonSize; children: string }
type WordsBase = { iconOnly?: false; icon?: ButtonIcon; href?: undefined; newTab?: undefined; linkIn?: undefined }
type QuietWords = WordsBase & { purpose: "quiet"; quietIn: QuietPlace }
type OtherWords = WordsBase & { purpose: Exclude<ButtonPurpose, "link" | "quiet">; quietIn?: undefined }
// A link says where it sits; an address makes it a real link, and only an address can take a new tab.
type LinkBase = {
  purpose: "link"
  iconOnly?: false
  icon?: ButtonIcon
  quietIn?: undefined
}
// In a sentence a link is a plain anchor: no size of its own, and always its address.
type LinkInText = AnchorPassed &
  LinkBase & { children: string; linkIn: "text"; href: string; newTab?: boolean; size?: undefined; disabled?: undefined }
type LinkWithAddress = AnchorPassed & Shared & LinkBase & { linkIn: "standalone"; href: string; newTab?: boolean; disabled?: boolean }
// Without an address a link only stands alone, as a button, so anchor-only attributes would be ignored.
type LinkWithoutAddress = AnchorPassed & Shared & LinkBase & {
  linkIn: "standalone"
  href?: undefined
  newTab?: undefined
  download?: undefined
  hrefLang?: undefined
  media?: undefined
  ping?: undefined
  referrerPolicy?: undefined
  type?: undefined
  disabled?: boolean
}
// An icon-only button says its words to a screen reader only.
type IconOnly = {
  iconOnly: true
  icon: ButtonIcon
  purpose: Exclude<ButtonPurpose, "link">
  href?: undefined
  newTab?: undefined
  quietIn?: undefined
  linkIn?: undefined
}

type ButtonProps = Passed & Shared & (QuietWords | OtherWords | IconOnly)
type LinkProps = LinkInText | LinkWithAddress | LinkWithoutAddress

export type ActionButtonProps = ButtonProps | LinkProps

/** The app's button: a screen picks it by purpose and passes words and an icon. */
export function ActionButton(props: ActionButtonProps) {
  if (props.purpose === "link") return <LinkAction {...props} />
  const { purpose, size = "md", icon: Icon, iconOnly = false, quietIn: _quietIn, children, ...rest } = props
  const look = purposeLook(purpose, size, iconOnly)
  const icon = Icon ? <Icon data-icon="inline-start" /> : null
  return (
    <Button {...rest} {...look} aria-label={iconOnly ? children : rest["aria-label"]}>
      {icon}
      {iconOnly ? null : children}
    </Button>
  )
}

function LinkAction({
  purpose: _purpose,
  size,
  icon: Icon,
  iconOnly: _iconOnly,
  quietIn: _quietIn,
  linkIn,
  href,
  newTab = false,
  disabled = false,
  children,
  onClick,
  onAuxClick,
  onKeyDown,
  ...anchor
}: LinkProps) {
  const look = linkLook(linkIn, size ?? "md")
  const icon = Icon ? (
    <Icon
      data-icon="inline-start"
      className={linkIn === "text" ? "inline size-[1em] align-[-0.125em]" : undefined}
    />
  ) : null
  const content = (
    <>
      {icon}
      {Icon && linkIn === "text" ? " " : null}
      {children}
    </>
  )
  const className = cn(look.className, disabled && "opacity-50 cursor-not-allowed!")
  const block = (event: { preventDefault(): void; stopPropagation(): void }) => {
    event.preventDefault()
    event.stopPropagation()
  }
  if (href === undefined) {
    return (
      <button
        {...(anchor as unknown as ComponentProps<"button">)}
        type="button"
        data-slot="button"
        className={className}
        disabled={disabled}
        aria-disabled={disabled || undefined}
        onClick={onClick as ComponentProps<"button">["onClick"]}
        onAuxClick={onAuxClick as ComponentProps<"button">["onAuxClick"]}
        onKeyDown={onKeyDown as ComponentProps<"button">["onKeyDown"]}
      >
        {content}
      </button>
    )
  }
  return (
    <a
      {...anchor}
      data-slot="button"
      {...(disabled ? { role: "link", tabIndex: -1 } : { href })}
      target={newTab && !disabled ? "_blank" : undefined}
      rel={newTab && !disabled ? "noopener noreferrer" : undefined}
      aria-disabled={disabled || undefined}
      className={className}
      onClick={(event) => {
        if (disabled) {
          block(event)
          return
        }
        onClick?.(event)
      }}
      onAuxClick={(event) => {
        if (disabled) {
          block(event)
          return
        }
        onAuxClick?.(event)
      }}
      onKeyDown={(event) => {
        if (disabled && (event.key === "Enter" || event.key === " ")) {
          block(event)
          return
        }
        onKeyDown?.(event)
      }}
    >
      {content}
    </a>
  )
}
