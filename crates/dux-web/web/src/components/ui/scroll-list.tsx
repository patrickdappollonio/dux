import * as React from "react"

import type { DraggableSyntheticListeners } from "@dnd-kit/core"
import { useScrollEdgesOf } from "@/hooks/use-scroll-edges"
import { rowDragTransform } from "@/lib/dragBounds"
import { cn } from "@/lib/utils"

/** Scrollable list container with [data-scroll-list-fade] edge masks.
 * `scroll="own"` owns the box; `scroll="enclosing"` marks the nearest scrolling ancestor. */
export type ScrollListProps = { children?: React.ReactNode } & (
  | {
      scroll: "own"
      /** "fill" takes remaining flex height, "peek" caps at ~3.5 rows, or an
       * explicit measured pixel height (undefined until measured). */
      height: "fill" | "peek" | { px: number | undefined }
      /** `gutter` keeps a stable scrollbar gutter pulled into the space beside
       * the list, so the rows still line up with what is above them. */
      scrollbar: "hidden" | "native" | "gutter"
      /** `pane` insets the rows from a pane's edges, with room above the first
       * one for a focus ring. */
      inset?: "pane"
      /** `flush` drops the scroll padding, for a box a whole number of rows
       * tall that must come to rest on a row. */
      reveal?: "clear" | "flush"
      scrollerRef?: (node: HTMLDivElement | null) => void
    }
  | { scroll: "enclosing" }
)

const FADE = "data-scroll-list-fade"
const OWN_BOX = "data-scroll-list-box"
const MORE_ABOVE = "data-more-above"
const MORE_BELOW = "data-more-below"
const SCROLLBAR_VAR = "--dux-list-fade-bar"

/** Caps peek lists at 3.5 shortcut rows (2.25rem fine, 2.75rem coarse/mobile);
 * `heldForCount` sizes a loading placeholder from the `--rows` CSS variable. */
export const PEEK = {
  cap: "max-h-[8.75rem] max-md:max-h-[9.625rem] pointer-coarse:max-h-[9.625rem]",
  held: "h-[8.75rem] max-md:h-[9.625rem] pointer-coarse:h-[9.625rem]",
  heldForCount:
    "h-[min(calc(var(--rows)*2.25rem),8.75rem)] max-md:h-[min(calc(var(--rows)*2.75rem),9.625rem)] pointer-coarse:h-[min(calc(var(--rows)*2.75rem),9.625rem)]",
} as const

const HEIGHT = {
  fill: "min-h-0 flex-1",
  peek: `flex flex-col ${PEEK.cap}`,
  px: "flex min-h-0 flex-col",
} as const

const SCROLLBAR = {
  hidden: "no-scrollbar",
  native: "",
  gutter: "-mr-2 pr-2 [scrollbar-gutter:stable]",
} as const

export function ScrollList(props: ScrollListProps) {
  return props.scroll === "own" ? <OwnBox {...props} /> : <EnclosedList>{props.children}</EnclosedList>
}

function OwnBox({
  height,
  scrollbar,
  inset,
  reveal,
  scrollerRef,
  children,
}: Extract<ScrollListProps, { scroll: "own" }>) {
  const [node, setNode] = React.useState<HTMLDivElement | null>(null)
  const { moreAbove, moreBelow, scrollbar: bar } = useScrollEdgesOf(node)
  const ref = React.useCallback(
    (next: HTMLDivElement | null) => {
      setNode(next)
      scrollerRef?.(next)
    },
    [scrollerRef],
  )
  const measured = typeof height === "object"
  return (
    <div
      ref={ref}
      {...{ [FADE]: "", [OWN_BOX]: "" }}
      data-scroll-list-flush={reveal === "flush" ? "" : undefined}
      data-more-above={moreAbove ? "" : undefined}
      data-more-below={moreBelow ? "" : undefined}
      style={
        {
          [SCROLLBAR_VAR]: `${bar}px`,
          ...(measured ? { height: height.px } : null),
        } as React.CSSProperties
      }
      className={cn(
        "overflow-y-auto",
        HEIGHT[measured ? "px" : height],
        SCROLLBAR[scrollbar],
        inset === "pane" && "px-2 pt-[3px] pb-2",
      )}
    >
      {children}
    </div>
  )
}

type Scroller = HTMLElement | "own" | null

function enclosingScroller(list: HTMLElement): Scroller {
  for (let el = list.parentElement; el !== null; el = el.parentElement) {
    if (el.hasAttribute(OWN_BOX)) return "own"
    if (el.dataset.slot === "scroll-area-viewport") return el
    if (el.dataset.slot === "modal-body") {
      return el.closest<HTMLElement>('[data-slot="scroll-area-viewport"]') ?? el
    }
    const overflow = getComputedStyle(el).overflowY
    if (overflow === "auto" || overflow === "scroll") return el
  }
  return null
}

// A box several enclosing lists share keeps its marks until the last one goes.
const marked = new WeakMap<HTMLElement, number>()

function mark(box: HTMLElement) {
  marked.set(box, (marked.get(box) ?? 0) + 1)
  box.setAttribute(FADE, "")
}

function unmark(box: HTMLElement) {
  const left = (marked.get(box) ?? 1) - 1
  if (left > 0) {
    marked.set(box, left)
    return
  }
  marked.delete(box)
  box.removeAttribute(FADE)
  box.removeAttribute(MORE_ABOVE)
  box.removeAttribute(MORE_BELOW)
  box.style.removeProperty(SCROLLBAR_VAR)
}

function EnclosedList({ children }: { children?: React.ReactNode }) {
  const [list, setList] = React.useState<HTMLDivElement | null>(null)
  const found = React.useMemo(() => (list === null ? undefined : enclosingScroller(list)), [list])
  const scroller = typeof found === "object" && found !== null ? found : null
  const { moreAbove, moreBelow, scrollbar } = useScrollEdgesOf(scroller)

  React.useEffect(() => {
    if (found === null) {
      console.error(
        'ScrollList scroll="enclosing" has no scrolling ancestor (a scroll area, a modal body, or an element with overflow-y auto or scroll), so it shows no shadow.',
      )
    }
  }, [found])

  // Uses data attributes and a CSS variable rather than classes so ancestor
  // re-renders (e.g. a modal body updating its className) do not clobber them.
  React.useLayoutEffect(() => {
    if (scroller === null) return
    mark(scroller)
    return () => unmark(scroller)
  }, [scroller])
  React.useLayoutEffect(() => {
    if (scroller === null) return
    scroller.toggleAttribute(MORE_ABOVE, moreAbove)
    scroller.toggleAttribute(MORE_BELOW, moreBelow)
    scroller.style.setProperty(SCROLLBAR_VAR, `${scrollbar}px`)
  }, [scroller, moreAbove, moreBelow, scrollbar])

  return <div ref={setList}>{children}</div>
}

/** Next listbox index for a navigation key, or null if unhandled.
 * `at === -1` (no active row) starts from the first row. */
export function scrollListMoveTarget(key: string, at: number, count: number): number | null {
  switch (key) {
    case "ArrowDown":
      return Math.min(at + 1, count - 1)
    case "ArrowUp":
      return Math.max(at - 1, 0)
    case "Home":
      return 0
    case "End":
      return count - 1
    default:
      return null
  }
}

/** Row wrapper for spacing, list/listbox semantics, and keyboard navigation
 * (ArrowUp/Down, Home, End) for `listbox` and `grid`; `none` and `list` move
 * nothing. The caller owns focus and the active row, and moves them in `onMove`.
 * `listbox` takes the active index `at`, where an arrow starts. `grid` holds
 * `ScrollListGridRow`s, each an entry and its own action button, and takes no
 * `at`: an arrow starts from the row that has focus. */
export type ScrollListRowsProps = {
  /** `none`: rows meet; `tight` and `normal`: 2px and 4px between rows. */
  gap: "none" | "tight" | "normal"
  children?: React.ReactNode
} & (
  | { semantics: "none" | "list" }
  | {
      semantics: "listbox"
      label: string
      movement: { count: number; at: number; onMove: (index: number) => void }
    }
  | {
      semantics: "grid"
      label: string
      movement: { count: number; onMove: (index: number) => void }
    }
)

const GAP = { none: "", tight: "gap-0.5", normal: "gap-1" } as const

export function ScrollListRows(props: ScrollListRowsProps) {
  const className = cn("flex flex-col", GAP[props.gap])
  if (props.semantics === "grid") {
    const { label, movement } = props
    return (
      <div
        role="treegrid"
        aria-label={label}
        className={className}
        // Capture, so a key on an action reaches the list before the action's
        // own handler (a menu button opens its menu on the arrows).
        onKeyDownCapture={(event) => gridKey(event, movement)}
      >
        {props.children}
      </div>
    )
  }
  if (props.semantics !== "listbox") {
    return props.semantics === "none" ? (
      <div className={className}>{props.children}</div>
    ) : (
      <ul className={className}>{props.children}</ul>
    )
  }
  const { label, movement } = props
  return (
    <ul
      role="listbox"
      aria-label={label}
      className={className}
      onKeyDown={(event) => {
        const target = scrollListMoveTarget(event.key, movement.at, movement.count)
        if (target === null || movement.count === 0) return
        event.preventDefault()
        movement.onMove(target)
      }}
    >
      {props.children}
    </ul>
  )
}

const ROW_INDEX = "data-scroll-list-row"
const ACTION_CELL = "data-scroll-list-action"

// A tree grid of flat rows: a row takes the focus as a listbox option would,
// and its action is a cell of it, one arrow key away.
function gridKey(
  event: React.KeyboardEvent<HTMLElement>,
  movement: { count: number; onMove: (index: number) => void },
) {
  const target = event.target as HTMLElement
  const row = target.closest<HTMLElement>(`[${ROW_INDEX}]`)
  if (row === null || !event.currentTarget.contains(row)) return
  const action = row.querySelector<HTMLElement>(`[${ACTION_CELL}]`)
  const onRow = target === row
  // Anything else in the row, and an open menu's items, keep their own keys.
  if (!onRow && (action === null || !action.contains(target))) return
  const index = Number(row.getAttribute(ROW_INDEX))
  const next = scrollListMoveTarget(event.key, index, movement.count)
  if (next !== null) {
    event.preventDefault()
    event.stopPropagation()
    movement.onMove(next)
    return
  }
  if (onRow && event.key === "ArrowRight") {
    const button = action?.querySelector<HTMLElement>("button:not(:disabled)")
    if (button == null) return
    event.preventDefault()
    button.focus()
  } else if (!onRow && event.key === "ArrowLeft") {
    event.preventDefault()
    event.stopPropagation()
    row.focus()
  }
}

// The row takes the focus; its ring is drawn on the entry's cell, as
// `FOCUS_RING` would draw it there, so it does not take in the action.
const ROW_FOCUS_RING =
  "group-focus-visible/row:border-ring group-focus-visible/row:ring-3 group-focus-visible/row:ring-ring/50"

export type ScrollListGridRowProps = {
  /** The row's place in the list, from 0. */
  index: number
  selected: boolean
  /** The row holds the list's one Tab stop. */
  tabbable: boolean
  disabled: boolean
  /** `tall` for a phone's rows. */
  height: "regular" | "tall"
  /** The entry's words and marks, which are also the row's name. */
  entry: React.ReactNode
  /** The row's own button (a `⋯` menu), in a cell of its own; none draws no cell. */
  action?: React.ReactNode
  onPress?: () => void
  /** Enter and Space on the row press it too. */
  pressByKey?: boolean
  /** The row itself took the focus. */
  onFocus?: () => void
  rowRef?: (el: HTMLElement | null) => void
  /** A sortable row's wiring: the entry's cell is where a drag starts, and
   * the row moves along the list by `offsetY` pixels while it is dragged. */
  drag?: {
    nodeRef: (el: HTMLElement | null) => void
    /** How far the drag has moved the row; null while it is not moved. */
    offsetY: number | null
    /** The drag library's transition for the row's settle. */
    transition: string | undefined
    listeners: DraggableSyntheticListeners
    dragging: boolean
  }
}

export function ScrollListGridRow({
  index,
  selected,
  tabbable,
  disabled,
  height,
  entry,
  action,
  onPress,
  pressByKey = false,
  onFocus,
  rowRef,
  drag,
}: ScrollListGridRowProps) {
  const entryId = React.useId()
  const hasAction = action !== undefined && action !== null && action !== false
  return (
    <div
      ref={(el) => {
        drag?.nodeRef(el)
        rowRef?.(el)
      }}
      style={
        drag === undefined
          ? undefined
          : {
              // A vertical list: the row moves on the Y axis only.
              transform: rowDragTransform(drag.offsetY === null ? null : { y: drag.offsetY }),
              transition: drag.transition,
            }
      }
      role="row"
      {...{ [ROW_INDEX]: index }}
      aria-labelledby={entryId}
      aria-selected={selected}
      aria-disabled={disabled || undefined}
      tabIndex={tabbable && !disabled ? 0 : -1}
      onFocus={(event) => {
        if (event.target === event.currentTarget) onFocus?.()
      }}
      onKeyDown={(event) => {
        if (event.target !== event.currentTarget || disabled || !pressByKey) return
        if (event.key === "Enter" || event.key === " ") {
          event.preventDefault()
          onPress?.()
        }
      }}
      className={cn(
        "group/row flex items-center gap-1 rounded-md outline-none hover:bg-muted/60",
        hasAction && "pr-1",
        selected && "bg-muted hover:bg-muted",
        disabled && "pointer-events-none opacity-60",
        drag?.dragging && "relative z-10 bg-muted opacity-80 shadow-lg",
      )}
    >
      <div
        id={entryId}
        {...(disabled ? undefined : drag?.listeners)}
        role="gridcell"
        onClick={disabled ? undefined : onPress}
        className={cn(
          "flex min-w-0 flex-1 cursor-default touch-manipulation items-center gap-2 rounded-md border border-transparent px-2 py-1.5",
          height === "tall" ? "min-h-14" : "min-h-12",
          ROW_FOCUS_RING,
        )}
      >
        {entry}
      </div>
      {hasAction ? (
        <div role="gridcell" {...{ [ACTION_CELL]: "" }} className="flex shrink-0">
          {action}
        </div>
      ) : null}
    </div>
  )
}
