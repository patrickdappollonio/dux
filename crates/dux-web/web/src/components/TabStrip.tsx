import {
  createContext,
  useCallback,
  useContext,
  useLayoutEffect,
  useRef,
  useState,
  type ComponentProps,
  type KeyboardEvent,
  type ReactNode,
  type Ref,
} from "react"

import { EllipsisMenuTrigger } from "@/components/EllipsisMenuTrigger"
import { Spinner } from "@/components/Spinner"
import { purposeLook } from "@/components/ui/action-button"
import { Button } from "@/components/ui/button"
import { DropdownMenu } from "@/components/ui/dropdown-menu"
import type { usePillSort } from "@/hooks/use-pill-sort"
import { REVEAL_ROW } from "@/lib/hoverReveal"
import { focusAdjacentTab, scrollFocusedTabIntoView } from "@/lib/tabFocusScroll"
import { cn } from "@/lib/utils"

// The tab strip and pill behind an agent's provider tabs, its terminal dock and
// the editor's file tabs; each strip supplies its pills' content and its controls.

const InStrip = createContext(false)

/** Scrollable horizontal tab list with fixed trailing controls outside `role="tablist"`.
 * Pass only `TabPill`s (optionally via `SortableStrip`) as children: arrow keys walk its children. */
export function TabStrip({
  label,
  besidePaneDivider,
  stripRef,
  trailing,
  children,
  "data-testid": testId,
}: {
  /** What a screen reader calls the list of tabs. */
  label: string
  /** True when the strip ends at a pane divider, adding tablet end padding
   * so the last control stays clear of the divider's 10px touch band. */
  besidePaneDivider: boolean
  stripRef?: Ref<HTMLDivElement>
  /** Controls after the pills: a + and whatever else the strip carries. */
  trailing?: ReactNode
  children: ReactNode
  "data-testid"?: string
}) {
  const scrollerRef = useRef<HTMLDivElement>(null)
  // Classic horizontal scrollbar height while tabs overflow; lifted onto
  // `trailing` via `marginBottom` so trailing controls stay level with pills.
  const [barHeight, setBarHeight] = useState(0)
  useLayoutEffect(() => {
    const scroller = scrollerRef.current
    if (!scroller || typeof ResizeObserver === "undefined") return
    const measure = () => setBarHeight(scroller.offsetHeight - scroller.clientHeight)
    const observer = new ResizeObserver(measure)
    observer.observe(scroller, { box: "border-box" })
    measure()
    return () => observer.disconnect()
  }, [])
  return (
    // Tablet coarse-pointer spacing: 8px gap clears adjacent tap margins, and
    // 18px end padding beside a pane divider clears its 10px band plus 8px margin.
    <div
      ref={stripRef}
      data-testid={testId}
      data-toast-clear
      onFocus={(e) => scrollFocusedTabIntoView(e.target)}
      className={cn(
        "flex items-center gap-1 border-b bg-muted/30 px-2 py-1.25 max-md:py-0.75 md:pointer-coarse:gap-2",
        besidePaneDivider && "md:pointer-coarse:pr-4.5",
      )}
    >
      {/* 3px padding paired with negative margin keeps focus rings inside the
          scroll clip without shifting layout. */}
      <div
        ref={scrollerRef}
        className="-mx-0.75 -my-0.75 min-w-0 overflow-x-auto px-0.75 py-0.75 scroll-px-2"
      >
        <div
          role="tablist"
          aria-label={label}
          aria-orientation="horizontal"
          className="flex w-max items-center gap-1 md:pointer-coarse:gap-2"
        >
          <InStrip.Provider value={true}>{children}</InStrip.Provider>
        </div>
      </div>
      {/* The box takes the free space, so a control with `ml-auto` still reaches
          the strip's far end. */}
      {trailing ? (
        <div
          className="flex flex-1 items-center gap-1 md:pointer-coarse:gap-2"
          style={{ marginBottom: barHeight }}
        >
          {trailing}
        </div>
      ) : null}
    </div>
  )
}

// The strip's box and tone: 24px, a 40px tap area on tablets via an 8px hit
// margin, and 40×36px on phones, where the vertical neighbours are the header
// and the pane. The hover repeats under `dark:` to outrank the quiet look's own.
const STRIP_BUTTON =
  "relative size-6 rounded-md text-muted-foreground after:absolute after:-inset-2 after:hidden hover:bg-background hover:text-foreground dark:hover:bg-background disabled:opacity-40 max-md:h-9 max-md:w-10 md:pointer-coarse:after:block"
// What the strip's pills and their ⋯ do, in place of the quiet look's: no
// border inside the box for the hover to stop at, no nudge when pressed, no
// fill while the button's menu is open, the browser's own focus outline, and
// only colours fading.
const AS_THE_STRIP =
  "border-0 transition-colors active:not-aria-[haspopup]:translate-y-0 aria-expanded:bg-transparent aria-expanded:text-muted-foreground data-[popup-open]:bg-transparent data-[popup-open]:text-muted-foreground aria-expanded:hover:bg-background aria-expanded:hover:text-foreground data-[popup-open]:hover:bg-background data-[popup-open]:hover:text-foreground focus-visible:ring-0 focus-visible:[outline-style:auto]"

/** Trailing icon button for a `TabStrip`: its + and its arrows. `loading` puts
 * the family's spinner in place of its icon, takes no press, and says busy to
 * a screen reader. */
export function TabStripButton({
  loading = false,
  ...props
}: Omit<ComponentProps<typeof Button>, "className" | "style" | "variant" | "size" | "toggle"> & {
  loading?: boolean
}) {
  // The family's purpose and size; the strip owns the box and tone its
  // controls share.
  const look = purposeLook("quiet", "xs", true)
  return (
    <Button
      {...props}
      disabled={props.disabled === true || loading}
      aria-busy={loading || undefined}
      variant={look.variant}
      size={look.size}
      className={cn(STRIP_BUTTON, AS_THE_STRIP)}
    >
      {loading ? <Spinner kind="ring" size="md" /> : props.children}
    </Button>
  )
}

/** Wrapper hit-area classes for a disabled `TabStripButton` on tablets,
 * where `pointer-events-none` disables the button's own hit margin. */
export const TAB_STRIP_BUTTON_DISABLED_TAP_AREA =
  "relative after:absolute after:-inset-2 after:hidden md:pointer-coarse:after:block"

type PillSort = ReturnType<typeof usePillSort>

type PillElementProps = Omit<
  ComponentProps<"div">,
  | "className"
  | "style"
  | "role"
  | "tabIndex"
  | "aria-selected"
  | "children"
  | "onClick"
  | "onKeyDown"
>

/** One pill, its slots in the order the props list them; other handlers, data
 * attributes and a ref land on the pill's element. */
export function TabPill({
  active,
  onSelect,
  sort,
  icon,
  badge,
  label,
  italic = false,
  marker,
  menu,
  trailing,
  ref,
  ...rest
}: PillElementProps & {
  active: boolean
  /** A click on the pill, or Enter or Space while the pill itself has focus. */
  onSelect: () => void
  /** Makes the pill draggable along a `SortableStrip`. */
  sort?: PillSort
  icon: ReactNode
  badge?: ReactNode
  label: ReactNode
  /** An editor preview tab's label. */
  italic?: boolean
  marker?: ReactNode
  /** The pill's `⋯` menu: the trigger's name and the menu's content. */
  menu?: { label: string; content: ReactNode }
  trailing?: ReactNode
}) {
  if (!useContext(InStrip)) {
    throw new Error("A TabPill renders inside a TabStrip, whose tab list its arrow keys walk.")
  }
  const setNodeRef = sort?.setNodeRef
  const attach = useCallback(
    (node: HTMLDivElement | null) => {
      setNodeRef?.(node)
      if (typeof ref === "function") ref(node)
      else if (ref) ref.current = node
    },
    [setNodeRef, ref],
  )
  // Compose pill and drag handlers before caller/tooltip handlers of the
  // same name so neither overwrites the other.
  const handlers: Record<string, unknown> = { ...rest }
  const first: Record<string, (event: never) => void> = {
    onClick: onSelect,
    onKeyDown: (e: KeyboardEvent<HTMLDivElement>) => {
      // Ignore keys from inner controls or portaled menu items that bubble
      // through React's synthetic event tree.
      if (e.target !== e.currentTarget) return
      if (e.key === "Enter" || e.key === " ") {
        e.preventDefault()
        onSelect()
        return
      }
      focusAdjacentTab(e)
    },
  }
  for (const [name, handler] of [
    ...Object.entries(first),
    ...Object.entries(sort?.listeners ?? {}),
  ]) {
    const after = handlers[name] as ((event: unknown) => void) | undefined
    handlers[name] =
      after === undefined
        ? handler
        : (event: never) => {
            handler(event)
            after(event)
          }
  }
  return (
    <div
      ref={attach}
      style={sort?.style}
      {...handlers}
      role="tab"
      aria-selected={active}
      tabIndex={0}
      // 36px touch height relaxes the 40px floor vertically only (neighbours are
      // the header and pane); zero phone vertical padding keeps child hit areas compact.
      className={cn(
        "flex shrink-0 cursor-pointer items-center gap-1.5 rounded-md border px-2 py-1 text-sm transition-colors max-md:min-h-9 max-md:py-0 md:pointer-coarse:min-h-9",
        REVEAL_ROW,
        // A long press starts a drag, so it must not select text or raise the
        // touch callout.
        sort && "touch-manipulation select-none [-webkit-touch-callout:none]",
        sort?.isDragging && "relative z-10 shadow-lg",
        active
          ? "border-border bg-background text-foreground"
          : "border-transparent bg-muted text-muted-foreground hover:text-foreground",
      )}
    >
      {icon}
      {badge}
      <span
        // Right padding inside the clipping box prevents italic ascender clipping
        // and avoids width shifts when toggling italic.
        className={cn("max-w-40 truncate pr-0.5", italic && "italic")}
      >
        {label}
      </span>
      {marker}
      {menu !== undefined ? (
        <DropdownMenu>
          <EllipsisMenuTrigger
            placement="tab-pill"
            reveal="hover-or-focus"
            aria-label={menu.label}
          />
          {menu.content}
        </DropdownMenu>
      ) : null}
      {trailing}
    </div>
  )
}
