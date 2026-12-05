import { Fragment, type ReactNode } from "react"

import { cn } from "@/lib/utils"

// Shared empty state: `page` fills a scrollable pane, `section` fits inline
// within a pane, and `compact` renders a single quiet line for dialogs/lists.
type RoomyEmptyState = {
  size: "page" | "section"
  /** A lucide glyph; drawn in a tile and hidden from a screen reader. */
  icon: ReactNode
  title: ReactNode
  description?: ReactNode | readonly ReactNode[]
} & (
  | {
      actions?: ReactNode
      announce?: false
    }
  | {
      /** A status region, for an empty state that appears while the user
       * types. Not with buttons: a status region would announce them. */
      announce: true
      actions?: never
    }
)

type CompactEmptyState = {
  size: "compact"
  title: ReactNode
  /** A status region, for an empty state that appears while the user types. */
  announce?: boolean
}

export type EmptyStateProps = RoomyEmptyState | CompactEmptyState

// Shared geometry across compact empty, loading, and failed-load lines so transitions do not shift.
const LIST_LINE = "px-3 py-6 text-center text-sm text-balance"

/** Centred list-row placeholder sharing compact EmptyState geometry.
 * Pass muted for plain text; spinners supply their own tone. */
export function ListLine({ children, muted = false }: { children: ReactNode; muted?: boolean }) {
  return (
    <div
      data-slot="list-line"
      className={cn("flex flex-col items-center gap-2", LIST_LINE, muted && "text-muted-foreground")}
    >
      {children}
    </div>
  )
}

export function EmptyState(props: EmptyStateProps) {
  const role = props.announce ? "status" : undefined
  if (props.size === "compact") {
    return (
      <p
        data-slot="empty"
        role={role}
        className={cn(LIST_LINE, "text-muted-foreground")}
      >
        {props.title}
      </p>
    )
  }
  const { size, icon, title, description, actions } = props
  const paragraphs: readonly ReactNode[] =
    description === undefined
      ? []
      : Array.isArray(description)
        ? description
        : [description]
  return (
    <div
      data-slot="empty"
      role={role}
      className={cn(
        // Avoids justify-center, which clips the top of overflowing content in a
        // scroller; the inner wrapper's my-auto centres only while there is room.
        "flex w-full min-w-0 flex-col items-center p-6 text-center text-balance",
        size === "page" && "h-full min-h-0 flex-1 overflow-y-auto",
      )}
    >
      <div className="my-auto flex w-full flex-col items-center gap-4">
        <div
          data-slot="empty-header"
          className="flex max-w-sm flex-col items-center gap-2"
        >
          <div
            aria-hidden
            className="mb-2 flex size-8 shrink-0 items-center justify-center rounded-lg bg-muted text-foreground [&_svg]:pointer-events-none [&_svg]:shrink-0 [&_svg:not([class*='size-'])]:size-4"
          >
            {icon}
          </div>
          <div className="font-heading text-sm font-medium tracking-tight">{title}</div>
          {paragraphs.map((paragraph, index) => (
            // The space is collapsed on screen between blocks; it keeps the
            // sentences apart in the text a script or a reader copies out.
            <Fragment key={index}>
              {" "}
              <div className="text-sm/relaxed text-muted-foreground [&_a]:underline [&_a]:underline-offset-4 [&_a:hover]:text-primary">
                {paragraph}
              </div>
            </Fragment>
          ))}
        </div>
        {actions ? (
          <div className="flex w-full max-w-sm min-w-0 flex-row flex-wrap items-center justify-center gap-4 text-sm">
            {actions}
          </div>
        ) : null}
      </div>
    </div>
  )
}
