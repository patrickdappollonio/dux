import * as React from "react"

import { useScrollEdgesOf } from "@/hooks/use-scroll-edges"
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
 * (ArrowUp/Down, Home, End); the caller owns active index `at` and focus. */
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
)

const GAP = { none: "", tight: "gap-0.5", normal: "gap-1" } as const

export function ScrollListRows(props: ScrollListRowsProps) {
  const className = cn("flex flex-col", GAP[props.gap])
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
