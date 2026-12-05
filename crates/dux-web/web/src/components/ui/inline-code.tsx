import { useCallback, useLayoutEffect, useRef, useState } from "react"

import { cn } from "@/lib/utils"

// Short chips stay whole (inline + whitespace-pre, not inline-block so trailing
// punctuation stays attached); chips wider than a row flow with sliced padding.
const CHIP_CLASSES = "inline rounded bg-muted px-1.5 py-0.5 font-mono text-[0.85em]"
const WHOLE_CLASSES = "whitespace-pre"
const FLOW_CLASSES = "[white-space-collapse:break-spaces] wrap-anywhere box-decoration-slice"

function InlineCode({ className, ref, children, ...props }: React.ComponentProps<"code">) {
  const own = useRef<HTMLElement>(null)
  const longerThanARow = useLongerThanARow(own, children)
  const setRef = useCallback(
    (node: HTMLElement | null) => {
      own.current = node
      if (typeof ref === "function") ref(node)
      else if (ref) ref.current = node
    },
    [ref],
  )
  return (
    <code
      ref={setRef}
      data-slot="inline-code"
      data-wrap={longerThanARow ? "flow" : "whole"}
      className={cn(CHIP_CLASSES, longerThanARow ? FLOW_CLASSES : WHOLE_CLASSES, className)}
      {...props}
    >
      {children}
    </code>
  )
}

function useLongerThanARow(chip: React.RefObject<HTMLElement | null>, content: React.ReactNode): boolean {
  const [longer, setLonger] = useState(false)
  useLayoutEffect(() => {
    const el = chip.current
    const block = el ? rowsOf(el) : null
    if (!el || !block) return
    const measure = () => setLonger(measureLonger(el, block))
    measure()
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure)
    observer?.observe(block)
    let live = true
    void document.fonts?.ready.then(() => {
      if (live) measure()
    })
    return () => {
      live = false
      observer?.disconnect()
    }
  }, [chip, content])
  return longer
}

function rowsOf(el: HTMLElement): HTMLElement | null {
  for (let node = el.parentElement; node; node = node.parentElement) {
    const display = getComputedStyle(node).display
    if (display !== "inline" && display !== "contents") return node
  }
  return null
}

function rowWidth(block: HTMLElement): number {
  const style = getComputedStyle(block)
  return block.clientWidth - (parseFloat(style.paddingLeft) || 0) - (parseFloat(style.paddingRight) || 0)
}

// Layout pixels per screen pixel for the block: 1 unless a transform scales it
// or an ancestor. A block not laid out at all (jsdom, a hidden row) reads 1.
function layoutScale(block: HTMLElement): number {
  const drawn = block.getBoundingClientRect().width
  const laidOut = block.offsetWidth
  return drawn > 0 && laidOut > 0 ? laidOut / drawn : 1
}

// Probes row width while flowing (so the chip cannot stretch a flex parent),
// then one-line width; scales screen rects to layout px for CSS-zoomed dialogs.
function measureLonger(el: HTMLElement, block: HTMLElement): boolean {
  const { display, width, maxWidth, whiteSpace, overflowWrap } = el.style
  const scale = layoutScale(block)
  el.style.whiteSpace = "pre-wrap"
  el.style.overflowWrap = "anywhere"
  const row = rowWidth(block) - trailingWidth(el) * scale
  el.style.display = "inline-block"
  el.style.width = "max-content"
  el.style.maxWidth = "none"
  const oneLine = el.getBoundingClientRect().width * scale
  el.style.display = display
  el.style.width = width
  el.style.maxWidth = maxWidth
  el.style.whiteSpace = whiteSpace
  el.style.overflowWrap = overflowWrap
  return oneLine > row + 0.5
}

// The width of the text glued to the chip's end: the run of the following text
// up to its first space, which a row cannot break away from the chip.
function trailingWidth(el: HTMLElement): number {
  const next = el.nextSibling
  if (!(next instanceof Text)) return 0
  const glued = /^\S+/.exec(next.data)
  if (!glued) return 0
  const range = document.createRange()
  range.setStart(next, 0)
  range.setEnd(next, glued[0].length)
  // jsdom's ranges cannot be measured.
  return typeof range.getBoundingClientRect === "function" ? range.getBoundingClientRect().width : 0
}

export { InlineCode }
