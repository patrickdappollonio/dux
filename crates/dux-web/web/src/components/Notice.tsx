import type { LucideIcon } from "lucide-react"
import { X } from "lucide-react"
import { type ComponentProps, type ReactNode, type Ref, useId } from "react"

import { DIALOG_ACTION_PURPOSE } from "@/components/modal/dialogAction"
import { ActionButton, type ButtonPurpose } from "@/components/ui/action-button"
import { cn } from "@/lib/utils"

// Shared notice surface (pane strip, app banner, or inline box) with fixed
// styling and ARIA roles; callers pass semantic props rather than classes.

export type NoticeShape = "strip" | "banner" | "box"
export type NoticeTone = "warning" | "danger" | "info" | "neutral"
// "none" gives the notice no role, for words announced some other way.
export type NoticeAnnounce = "alert" | "status" | "static" | "none"
// "strong" heightens border and fill contrast for critical banners and prompts.
export type NoticeEmphasis = "normal" | "strong"
// The one place a notice is asked to hang: flush under a pane card's header.
export type NoticePlacement = "under-card-header"

interface ToneLook {
  frame: string
  strongFrame?: string
  icon: string
  heading: string
}

const TONE: Record<NoticeTone, ToneLook> = {
  warning: {
    frame: "border-dux-warning/40 bg-dux-warning/10",
    strongFrame: "border-dux-warning bg-dux-warning/10",
    icon: "text-dux-warning",
    heading: "text-dux-warning",
  },
  danger: {
    frame: "border-destructive/50 bg-destructive/10",
    strongFrame: "border-destructive/60 bg-destructive/20 text-foreground",
    icon: "text-destructive",
    heading: "text-destructive",
  },
  info: { frame: "border-border bg-muted/40 text-muted-foreground", icon: "", heading: "" },
  neutral: { frame: "border-border bg-card text-card-foreground", icon: "", heading: "" },
}

const DEFAULT_ANNOUNCE: Record<NoticeTone, "alert" | "status"> = {
  warning: "status",
  danger: "alert",
  info: "status",
  neutral: "status",
}

const ROLE: Record<NoticeAnnounce, "alert" | "status" | "note" | undefined> = {
  alert: "alert",
  status: "status",
  static: "note",
  none: undefined,
}

const PLACEMENT: Record<NoticePlacement, string> = { "under-card-header": "-mt-4" }

export interface NoticeAction {
  label: string
  onSelect: () => void
  // "quiet" for secondary dismiss, "danger" for destructive actions, "dialog" for an
  // action that stands alone in a dialog, drawn as DIALOG_ACTION_PURPOSE says.
  look?: "default" | "quiet" | "danger" | "dialog"
  // A strip's or banner's actions are `sm`; `dialog` names the dialog buttons'
  // `md`, for the actions of a strip inside a dialog, so the pair stays even.
  size?: "dialog"
  icon?: LucideIcon
  disabled?: boolean
  // The button family's wait: a spinner, no press, and the focus kept.
  loading?: boolean
  autoFocus?: boolean
  buttonRef?: Ref<HTMLButtonElement>
  testId?: string
}

const PURPOSE = {
  default: "standard",
  danger: "danger",
  dialog: DIALOG_ACTION_PURPOSE,
} as const satisfies Record<
  Exclude<NonNullable<NoticeAction["look"]>, "quiet">,
  ButtonPurpose
>

export interface NoticeProps
  extends Omit<ComponentProps<"div">, "role" | "title" | "children" | "className" | "style"> {
  shape: NoticeShape
  tone: NoticeTone
  announce?: NoticeAnnounce
  emphasis?: NoticeEmphasis
  icon?: LucideIcon
  // Overrides the icon color independently of the notice tone.
  iconTone?: NoticeTone
  // Bold heading line rendered above the body.
  title?: ReactNode
  // A bold first sentence run into the words, in the tone's heading colour.
  lead?: ReactNode
  children: ReactNode
  // Full-width content rendered below the body in box shape.
  below?: ReactNode
  actions?: readonly NoticeAction[]
  // Adds a trailing dismiss button in strip and banner shapes.
  onDismiss?: () => void
  placement?: NoticePlacement
}

export function Notice({
  shape,
  tone,
  announce,
  emphasis = "normal",
  icon: Icon,
  iconTone,
  title,
  lead,
  children,
  below,
  actions,
  onDismiss,
  placement,
  ...rest
}: NoticeProps) {
  const titleId = useId()
  const strip = shape === "strip"
  const banner = shape === "banner"
  const stacked = (!strip && !banner) || title != null
  const look = TONE[tone]
  const frame = emphasis === "strong" ? (look.strongFrame ?? look.frame) : look.frame
  // Keyed by place: two actions may share their words.
  const buttons = actions?.map((a, index) => {
    const shared = {
      ref: a.buttonRef,
      size: a.size === "dialog" || !(strip || banner) ? "md" : "sm",
      icon: a.icon,
      disabled: a.disabled,
      loading: a.loading,
      autoFocus: a.autoFocus,
      "data-testid": a.testId,
      onClick: a.onSelect,
    } as const
    // A notice's actions sit together in its own row of controls.
    return a.look === "quiet" ? (
      <ActionButton key={index} {...shared} purpose="quiet" quietIn="controlStrip">
        {a.label}
      </ActionButton>
    ) : (
      <ActionButton key={index} {...shared} purpose={PURPOSE[a.look ?? "default"]}>
        {a.label}
      </ActionButton>
    )
  })
  const words = (
    <>
      {lead != null ? <strong className={cn("font-semibold", look.heading)}>{lead}</strong> : null}
      {lead != null ? " " : null}
      {children}
    </>
  )
  const body = (
    // basis-40 lets a strip's buttons drop under the words on a narrow screen
    // instead of squeezing them to a sliver.
    <div className={cn("min-w-0 flex-1", strip && "basis-40")}>
      {title != null ? (
        <>
          <div id={titleId} className={cn("font-semibold", look.heading)}>
            {title}
          </div>
          <div className="mt-0.5 text-foreground/80">{words}</div>
        </>
      ) : (
        words
      )}
    </div>
  )
  const iconColor = TONE[iconTone ?? tone].icon
  const icon = Icon ? (
    <Icon
      aria-hidden
      className={cn(
        "shrink-0",
        banner ? "hidden size-5 md:block" : "size-4",
        stacked && "mt-0.5",
        iconColor,
      )}
    />
  ) : null
  return (
    <div
      {...rest}
      role={ROLE[announce ?? DEFAULT_ANNOUNCE[tone]]}
      aria-labelledby={title != null ? titleId : undefined}
      data-toast-clear={strip ? "" : undefined}
      className={cn(
        "shrink-0 text-sm",
        frame,
        strip
          ? cn(
              "flex flex-wrap gap-x-2 gap-y-2 border-b px-3 py-2",
              stacked ? "items-start" : "items-center",
            )
          : banner
            ? "flex flex-col gap-2 border-b px-4 py-2.5 md:flex-row md:items-center md:gap-4"
            : "flex flex-col gap-3 rounded-md border p-3",
        placement && PLACEMENT[placement],
      )}
    >
      {strip || banner ? (
        <>
          {icon}
          {body}
          {buttons ? <div className="flex shrink-0 gap-2">{buttons}</div> : null}
          {onDismiss ? (
            // Quiet and icon-only: the sentence is its only neighbour, so a
            // stray tap lands on text; a finger still gets the touch floor.
            <ActionButton purpose="quiet" size="sm" icon={X} iconOnly onClick={onDismiss}>
              Dismiss this notice
            </ActionButton>
          ) : null}
        </>
      ) : (
        <>
          <div className="flex items-start gap-2">
            {icon}
            {body}
          </div>
          {below}
          {buttons ? <div className="flex justify-end gap-3">{buttons}</div> : null}
        </>
      )}
    </div>
  )
}
