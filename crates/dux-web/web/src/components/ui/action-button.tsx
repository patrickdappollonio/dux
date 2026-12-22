import { ChevronDown } from "lucide-react"
import { useId, type ComponentProps, type ComponentType, type ReactNode } from "react"

import { Spinner, type RingSize } from "@/components/Spinner"
import { StartTruncatedText } from "@/components/StartTruncatedText"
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

/** Height on a computer: 24, 28, 32 or 36px, and on a phone and under a finger
 * 40px, a finger's size. `xl` is that size everywhere, so it never grows. */
export type ButtonSize = "xs" | "sm" | "md" | "lg" | "xl"
export const BUTTON_SIZES = ["xs", "sm", "md", "lg", "xl"] as const satisfies readonly ButtonSize[]

export type ButtonIcon = ComponentType<{ className?: string; "data-icon"?: string }>

const VARIANT = {
  primary: "default",
  standard: "outline",
  quiet: "ghost",
  danger: "destructive",
  link: "link",
} as const satisfies Record<ButtonPurpose, string>

const WORDS_SIZE = { xs: "xs", sm: "sm", md: "default", lg: "lg", xl: "lg" } as const satisfies Record<ButtonSize, string>
const ICON_SIZE = { xs: "icon-xs", sm: "icon-sm", md: "icon", lg: "icon-lg", xl: "icon-lg" } as const satisfies Record<ButtonSize, string>
// A finger's size, 40px: the height the app's fields, tabs and rows take on a
// phone and under a finger. Every class below that reaches it says `10`.
// The one size the base look lacks, laid over its largest.
const AT_FLOOR = { words: "h-10", icon: "size-10" }
export const TOUCH_HEIGHT = "max-md:min-h-10 pointer-coarse:min-h-10"
export const TOUCH_WIDTH = "max-md:min-w-10 pointer-coarse:min-w-10"
const AT_LEAST_FINGER = "min-h-10"

/** How a button reaches a finger's size on a phone and under a finger.
 * - `grow`: the button itself is 40px tall.
 * - `overhang`: the button keeps its height and its press area reaches 40px
 *   above and below it; the call site names the neighbours on that axis that
 *   leave the room, which must be inert or measurably clear. */
export type ButtonTouch = "grow" | "overhang"

/** How an icon-only button reaches a finger's size.
 * - `grow`: the square itself is 40px.
 * - `around`: the square keeps its size and its press area reaches 40px on
 *   every side, for a button in a surface's corner whose neighbours are the
 *   surface's edges and its title's words. */
export type IconTouch = "grow" | "around"

// The press area overhangs the padding box (the border is 1px) by half of what
// it lacks of 40px: xs 22px, sm 26px, md 30px and lg 34px inside the border.
const OVERHANG = {
  xs: "after:-inset-y-[9px]",
  sm: "after:-inset-y-[7px]",
  md: "after:-inset-y-[5px]",
  lg: "after:-inset-y-[3px]",
  xl: "",
} as const satisfies Record<ButtonSize, string>
const OVERHANG_AREA = "relative after:absolute after:inset-x-0 after:hidden max-md:after:block pointer-coarse:after:block"
const AROUND = {
  xs: "after:-inset-[9px]",
  sm: "after:-inset-[7px]",
  md: "after:-inset-[5px]",
  lg: "after:-inset-[3px]",
  xl: "",
} as const satisfies Record<ButtonSize, string>
const AROUND_AREA = "relative after:absolute after:hidden max-md:after:block pointer-coarse:after:block"

/** The look of a button purpose at `size`, touch floor included, for the family's own pieces. */
export function purposeLook(
  purpose: Exclude<ButtonPurpose, "link">,
  size: ButtonSize,
  iconOnly: boolean,
  touch: ButtonTouch | IconTouch | "listRow" = "grow",
) {
  const atFloor = size === "xl"
  return {
    variant: VARIANT[purpose],
    size: iconOnly ? ICON_SIZE[size] : WORDS_SIZE[size],
    className: cn(
      atFloor && (iconOnly ? AT_FLOOR.icon : AT_FLOOR.words),
      !atFloor && touchFloor(size, iconOnly, touch),
      // A fill stops inside its transparent border unless it paints the border
      // box, and would sit 2px shorter than an outlined button beside it.
      FILLED.includes(purpose) && "bg-clip-border",
    ),
  }
}

const FILLED: readonly ButtonPurpose[] = ["primary", "danger"]

function touchFloor(size: ButtonSize, iconOnly: boolean, touch: ButtonTouch | IconTouch | "listRow") {
  if (touch === "listRow") return undefined
  if (touch === "overhang") return cn(OVERHANG_AREA, OVERHANG[size], iconOnly && TOUCH_WIDTH)
  if (touch === "around") return cn(AROUND_AREA, AROUND[size])
  return cn(TOUCH_HEIGHT, iconOnly && TOUCH_WIDTH)
}

// The spinner is the size of the icon it stands in for: a button's icon follows
// its size, an icon-only button's is 16px from sm up, and a standing-alone
// link's is always 16px.
const SPINNER = { xs: "xs", sm: "sm", md: "md", lg: "md", xl: "md" } as const satisfies Record<ButtonSize, RingSize>
const ICON_ONLY_SPINNER = { xs: "xs", sm: "md", md: "md", lg: "md", xl: "md" } as const satisfies Record<ButtonSize, RingSize>
const LINK_SPINNER: RingSize = "md"

const FILL = cn("h-auto w-full py-2 text-center whitespace-normal", AT_LEAST_FINGER)
const ROW = "w-full min-w-0 justify-start text-left"
const WIDTH = {
  fit: "",
  fill: FILL,
  stretch: "w-full",
  row: ROW,
  rowWrap: cn(ROW, "h-auto py-1 leading-tight whitespace-normal", AT_LEAST_FINGER),
  shrink: "min-w-0 shrink",
  shrinkStart: "min-w-0 shrink justify-start",
} as const satisfies Record<ButtonWidth, string>

// Folded away on a phone, the words leave the icon in the middle of a finger's
// square: the padding a size keeps beside an icon goes too.
const FOLD = {
  phone: {
    words: "max-md:sr-only",
    button:
      "max-md:min-w-10 max-md:px-0 max-md:has-data-[icon=inline-start]:pl-0 max-md:has-data-[icon=inline-end]:pr-0",
  },
  narrowListHeader: { words: "@max-[15rem]/list-header:sr-only", button: "" },
} as const satisfies Record<FoldWords, { words: string; button: string }>

const PATH_WORDS = "font-mono text-foreground"

// A row's words are an item of their own, so a label too long can shrink.
function words(children: string, width: ButtonWidth, wordsAre?: WordsAre): ReactNode {
  if (width === "shrinkStart") {
    return <StartTruncatedText text={children} className={wordsAre === "path" ? PATH_WORDS : undefined} />
  }
  if (width === "row" || width === "shrink") return <span className="min-w-0 truncate">{children}</span>
  if (width === "rowWrap") return <span className="min-w-0">{children}</span>
  return children
}

// A button that takes no press but keeps the keyboard focus: base-ui marks it
// aria-disabled rather than disabled, so the dimming is keyed to that.
export const KEEPS_FOCUS = "aria-disabled:pointer-events-none aria-disabled:opacity-50 aria-disabled:cursor-not-allowed"

/** What a family button shows before its words. A button without an icon
 * reserves nothing for the spinner: it grows by the spinner while it loads. */
export function loadingLead(
  size: ButtonSize,
  Icon: ButtonIcon | undefined,
  iconOnly: boolean,
  loading: boolean | undefined,
  link = false,
): ReactNode {
  const spinner = <Spinner size={link ? LINK_SPINNER : (iconOnly ? ICON_ONLY_SPINNER : SPINNER)[size]} />
  return loading
    ? Icon && !iconOnly
      ? // Marked as the icon it replaces, so the button keeps that icon's padding.
        <span data-icon="inline-start" className="contents">{spinner}</span>
      : spinner
    : Icon
      ? <Icon data-icon="inline-start" />
      : null
}

/** Whether a link runs inside a line of text or stands alone on its own row. */
export type LinkPlacement = "text" | "standalone"
export const LINK_PLACEMENTS = ["text", "standalone"] as const satisfies readonly LinkPlacement[]

const LINK =
  "border-0 bg-clip-padding text-primary underline underline-offset-4 leading-[inherit] transition-colors select-none cursor-pointer hover:decoration-2 [&_svg]:pointer-events-none [&_svg]:shrink-0 [&_svg:not([class*='size-'])]:size-4"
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
      size === "xl" ? AT_FLOOR.words : TOUCH_HEIGHT,
      "inline-flex items-center justify-center gap-1 rounded-md",
    ),
  }
}

/** Where a quiet button with words sits, which is what makes it read as an action. The
 * place already groups controls, so the words need no border to be seen as one. */
export type QuietPlace = "toolbar" | "menu" | "tabStrip" | "list" | "controlStrip"
export const QUIET_PLACES = ["toolbar", "menu", "tabStrip", "list", "controlStrip"] as const satisfies readonly QuietPlace[]

// A raw `aria-pressed` still type-checks, as every hyphenated JSX attribute
// does; the button sets its own from `pressed` after the caller's props.
type Passed = Omit<
  ComponentProps<typeof Button>,
  "className" | "style" | "children" | "render" | "variant" | "size" | "toggle" | "aria-pressed"
>
type AnchorPassed = Omit<ComponentProps<"a">, "className" | "style" | "children" | "href" | "target" | "rel">

type Shared = {
  size?: ButtonSize
  children: string
  /** A spinner in place of the icon, or before the words when there is none, no
   * press, busy to a screen reader, and the keyboard focus kept. */
  loading?: boolean
}
/** How wide a button is.
 * - `fit`: as wide as its words.
 * - `fill`: across the cell that holds it, its words centred and wrapping, at
 *   least a finger tall at any width: a phone's stacked buttons.
 * - `stretch`: across the cell that holds it, its words centred on one line,
 *   at its size's own height: a card's one action.
 * - `row`: across the cell that holds it, its words at the left edge as a
 *   list's rows are; a label too long ends in an ellipsis.
 * - `rowWrap`: as `row`, but a label too long wraps, at least a finger tall.
 * - `shrink`: as wide as its words while there is room; in a crowded row it
 *   gives way, its words ending in an ellipsis.
 * - `shrinkStart`: as `shrink`, with its words at the left edge and cut at
 *   their start, so a path keeps its tail. */
export type ButtonWidth = "fit" | "fill" | "stretch" | "row" | "rowWrap" | "shrink" | "shrinkStart"

/** What the words of a button are.
 * - `path`: a file path, drawn in the monospace face. */
export type WordsAre = "path"

/** A list's whole row: the button is as tall as the row, in pixels, and
 * `indentRem` is the padding before its icon, or its words when it has none,
 * as the list's other rows indent theirs.
 * It has no touch floor of its own, being exactly as tall as the list's rows;
 * the call site names those rows as its neighbours. */
export type ListRow = { height: number; indentRem: number }

type Sizing =
  | { width?: ButtonWidth; touch?: ButtonTouch; listRow?: undefined }
  | { listRow: ListRow; width?: undefined; touch?: undefined }
/** A toggle that stays pressed while it is on: `true` or `false` makes the
 * button a toggle that says which it is and is filled while on; left out, the
 * button has no pressed state. */
type Toggle = { pressed?: boolean }
/** Where the words fold away, leaving the icon; a screen reader still hears them.
 * - `phone`: at a phone's width, where the icon is then a finger's square.
 * - `narrowListHeader`: in a list's header narrower than 15rem, the header
 *   naming itself `@container/list-header`. */
export type FoldWords = "phone" | "narrowListHeader"
type Folding = { foldWords: FoldWords; icon: ButtonIcon } | { foldWords?: undefined }
type WordsBase = {
  iconOnly?: false
  icon?: ButtonIcon
  linkIn?: undefined
  wordsAre?: WordsAre
  /** It opens a menu of choices, so it ends in a down chevron; `working` puts
   * a spinner in the chevron's place while an action from that menu runs, the
   * button still pressable so the menu stays reachable. */
  opensMenu?: boolean | "working"
  /** A smaller, quieter line under the words, for a button that names a choice
   * and says what it does. The words alone name the button; the line is its
   * description. Meant for `rowWrap`, where both wrap. */
  description?: string
} & Toggle &
  Sizing &
  Folding
type QuietWords = WordsBase & { purpose: "quiet"; quietIn: QuietPlace; href?: undefined; newTab?: undefined }
type OtherWords = WordsBase & {
  purpose: Exclude<ButtonPurpose, "link" | "quiet">
  quietIn?: undefined
  href?: undefined
  newTab?: undefined
}
// An address makes the button an anchor that opens it, in the purpose's look.
// It never loads; disabled, it stays the same anchor without its address, so
// it keeps the focus it has.
type AddressWords = AnchorPassed & {
  iconOnly?: false
  icon?: ButtonIcon
  linkIn?: undefined
  width?: ButtonWidth
  touch?: ButtonTouch
  listRow?: undefined
  purpose: Exclude<ButtonPurpose, "link" | "quiet">
  size?: ButtonSize
  children: string
  quietIn?: undefined
  href: string
  newTab?: boolean
  loading?: undefined
  disabled?: boolean
  pressed?: undefined
  foldWords?: undefined
  description?: undefined
}
// A link says where it sits; an address makes it a real link, and only an address can take a new tab.
type LinkBase = {
  purpose: "link"
  iconOnly?: false
  icon?: ButtonIcon
  quietIn?: undefined
  pressed?: undefined
  foldWords?: undefined
  description?: undefined
}
// In a sentence a link is a plain anchor: no size of its own, and always its address.
type LinkInText = AnchorPassed &
  LinkBase & {
    children: string
    linkIn: "text"
    href: string
    newTab?: boolean
    size?: undefined
    disabled?: undefined
    loading?: undefined
    width?: undefined
  }
type LinkWithAddress = AnchorPassed &
  Shared &
  LinkBase & { linkIn: "standalone"; href: string; newTab?: boolean; disabled?: boolean; width?: ButtonWidth }
// An icon-only button says its words to a screen reader only.
type IconOnly = {
  width?: undefined
  listRow?: undefined
  touch?: IconTouch
  opensMenu?: undefined
  iconOnly: true
  icon: ButtonIcon
  purpose: Exclude<ButtonPurpose, "link">
  href?: undefined
  newTab?: undefined
  quietIn?: undefined
  linkIn?: undefined
  foldWords?: undefined
  wordsAre?: undefined
  description?: undefined
} & Toggle

type ButtonProps = (Passed & Shared & (QuietWords | OtherWords | IconOnly)) | AddressWords
type LinkProps = LinkInText | LinkWithAddress

export type ActionButtonProps = ButtonProps | LinkProps

/** The app's button: a screen picks it by purpose and passes words and an icon. */
export function ActionButton(props: ActionButtonProps) {
  const descriptionId = useId()
  if (props.purpose === "link") return <LinkAction {...props} />
  if (props.href !== undefined) return <AddressButton {...props} />
  const {
    purpose,
    size = "md",
    icon: Icon,
    iconOnly = false,
    quietIn: _quietIn,
    loading,
    width = "fit",
    touch = "grow",
    listRow,
    opensMenu = false,
    pressed,
    foldWords,
    wordsAre,
    description,
    href: _href,
    newTab: _newTab,
    children,
    ...rest
  } = props
  const look = purposeLook(purpose, size, iconOnly, listRow ? "listRow" : touch)
  const lead = loadingLead(size, Icon, iconOnly, loading)
  const keepsFocus = loading === true || (rest.disabled === true && rest.focusableWhenDisabled === true)
  const className = cn(
    look.className,
    WIDTH[listRow ? "row" : width],
    keepsFocus && KEEPS_FOCUS,
    foldWords && FOLD[foldWords].button,
    description !== undefined &&
      "h-auto min-h-10 items-start justify-start gap-2.5 py-2 whitespace-normal [&>[data-icon=inline-start]]:mt-0.5",
  )
  return (
    <Button
      {...rest}
      style={listRow ? { height: listRow.height, paddingLeft: `${listRow.indentRem}rem` } : undefined}
      variant={look.variant}
      size={look.size}
      toggle={pressed !== undefined}
      aria-pressed={pressed}
      className={className}
      disabled={rest.disabled === true || loading === true}
      focusableWhenDisabled={rest.focusableWhenDisabled ?? (loading ? true : undefined)}
      aria-busy={loading || opensMenu === "working" ? true : undefined}
      aria-label={iconOnly || description !== undefined ? children : rest["aria-label"]}
      aria-describedby={description !== undefined ? descriptionId : rest["aria-describedby"]}
    >
      {lead}
      {iconOnly ? null : description !== undefined ? (
        <span className="flex min-w-0 flex-col gap-px">
          <span>{children}</span>
          <span id={descriptionId} className="text-xs leading-snug font-normal text-muted-foreground">
            {description}
          </span>
        </span>
      ) : foldWords ? (
        <span className={FOLD[foldWords].words}>{children}</span>
      ) : (
        words(children, listRow ? "row" : width, wordsAre)
      )}
      {opensMenu === "working" ? (
        <span data-icon="inline-end" className="contents">
          <Spinner size={SPINNER[size]} />
        </span>
      ) : opensMenu ? (
        <ChevronDown data-icon="inline-end" />
      ) : null}
    </Button>
  )
}

function AddressButton({
  purpose,
  size = "md",
  icon: Icon,
  iconOnly: _iconOnly,
  quietIn: _quietIn,
  linkIn: _linkIn,
  width = "fit",
  touch = "grow",
  listRow: _listRow,
  href,
  newTab = false,
  loading: _loading,
  disabled = false,
  children,
  onClick,
  onAuxClick,
  onKeyDown,
  ...anchor
}: AddressWords) {
  const look = purposeLook(purpose, size, false, touch)
  const block = (event: { preventDefault(): void; stopPropagation(): void }) => {
    event.preventDefault()
    event.stopPropagation()
  }
  return (
    <a
      {...anchor}
      data-slot="button"
      {...(disabled ? { role: "link", tabIndex: 0, "aria-disabled": true } : { href })}
      target={newTab && !disabled ? "_blank" : undefined}
      rel={newTab && !disabled ? "noopener noreferrer" : undefined}
      className={cn(
        buttonVariants({ variant: look.variant, size: look.size }),
        look.className,
        WIDTH[width],
        disabled && KEEPS_FOCUS,
      )}
      onClick={(event) => (disabled ? block(event) : onClick?.(event))}
      onAuxClick={(event) => (disabled ? block(event) : onAuxClick?.(event))}
      onKeyDown={(event) => {
        if (disabled && (event.key === "Enter" || event.key === " ")) block(event)
        else onKeyDown?.(event)
      }}
    >
      {Icon ? <Icon data-icon="inline-start" /> : null}
      {words(children, width)}
    </a>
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
  loading,
  width = "fit",
  children,
  onClick,
  onAuxClick,
  onKeyDown,
  ...anchor
}: LinkProps) {
  const look = linkLook(linkIn, size ?? "md")
  const standaloneLead = loadingLead(size ?? "md", Icon, false, loading, true)
  const icon =
    linkIn === "text" ? (
      Icon ? <Icon data-icon="inline-start" className="inline size-[1em] align-[-0.125em]" /> : null
    ) : (
      standaloneLead
    )
  const content = (
    <>
      {icon}
      {Icon && linkIn === "text" ? " " : null}
      {linkIn === "text" ? children : words(children, width)}
    </>
  )
  const busy = loading === true
  const className = cn(
    look.className,
    linkIn === "standalone" && WIDTH[width],
    disabled && "opacity-50 cursor-not-allowed",
    busy && KEEPS_FOCUS,
  )
  // Loading takes no press, as disabled does, but keeps the focus it has.
  const inert = disabled || busy
  const block = (event: { preventDefault(): void; stopPropagation(): void }) => {
    event.preventDefault()
    event.stopPropagation()
  }
  return (
    <a
      {...anchor}
      data-slot="button"
      {...(disabled ? { role: "link", tabIndex: -1 } : busy ? { role: "link", tabIndex: 0 } : { href })}
      target={newTab && !inert ? "_blank" : undefined}
      rel={newTab && !inert ? "noopener noreferrer" : undefined}
      aria-disabled={inert || undefined}
      aria-busy={busy || undefined}
      className={className}
      onClick={(event) => {
        if (inert) {
          block(event)
          return
        }
        onClick?.(event)
      }}
      onAuxClick={(event) => {
        if (inert) {
          block(event)
          return
        }
        onAuxClick?.(event)
      }}
      onKeyDown={(event) => {
        if (inert && (event.key === "Enter" || event.key === " ")) {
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
