import { useCallback, useLayoutEffect, useRef, useState } from "react"

type Part = "header" | "title" | "recap" | "editor" | "trigger"

function px(value: string): number {
  const parsed = Number.parseFloat(value)
  return Number.isFinite(parsed) ? parsed : 0
}

// Excludes the shrinkable recap; all measured widths stay invariant across
// folding (editor stays laid out off-flow) so folding cannot oscillate.
function tooNarrow(nodes: Record<Part, HTMLElement | null>): boolean | null {
  const { header, title, recap, editor, trigger } = nodes
  if (!header || !title || !editor || !trigger) return null
  const style = getComputedStyle(header)
  const room = header.clientWidth - px(style.paddingLeft) - px(style.paddingRight)
  if (room <= 0) return null
  // A recap squeezed to nothing still leaves its flex gap beside the title.
  const titleGap = recap && title.parentElement
    ? px(getComputedStyle(title.parentElement).columnGap)
    : 0
  const buttonGap = trigger.parentElement
    ? px(getComputedStyle(trigger.parentElement).columnGap)
    : 0
  const needed =
    title.scrollWidth +
    titleGap +
    px(style.columnGap) +
    editor.offsetWidth +
    buttonGap +
    trigger.offsetWidth
  // +1px slack covers scrollWidth integer rounding so the title clears the button.
  return needed + 1 > room
}

/** Measures whether the Changes header folds its editor button into the
 * overflow menu, returning `folded` and refs for the observed elements. */
export function useChangesHeaderFold() {
  const [folded, setFolded] = useState(false)
  const nodes = useRef<Record<Part, HTMLElement | null>>({
    header: null,
    title: null,
    recap: null,
    editor: null,
    trigger: null,
  })
  const observer = useRef<ResizeObserver | null>(null)
  const focusInFolding = useRef(false)

  const measure = useCallback(() => {
    const next = tooNarrow(nodes.current)
    if (next === null) return
    // The button that folds is the `⋯`'s sibling.
    const trigger = nodes.current.trigger
    const active = document.activeElement
    focusInFolding.current =
      next && active !== trigger && (trigger?.parentElement?.contains(active) ?? false)
    setFolded(next)
  }, [])

  const track = useCallback(
    (part: Part, node: HTMLElement | null) => {
      const previous = nodes.current[part]
      if (previous === node) return
      if (previous) observer.current?.unobserve(previous)
      nodes.current[part] = node
      if (node) observer.current?.observe(node)
      measure()
    },
    [measure],
  )
  const headerRef = useCallback((node: HTMLElement | null) => track("header", node), [track])
  const titleRef = useCallback((node: HTMLElement | null) => track("title", node), [track])
  const recapRef = useCallback((node: HTMLElement | null) => track("recap", node), [track])
  const editorRef = useCallback((node: HTMLElement | null) => track("editor", node), [track])
  const triggerRef = useCallback((node: HTMLElement | null) => track("trigger", node), [track])

  useLayoutEffect(() => {
    if (folded && focusInFolding.current) nodes.current.trigger?.focus()
    focusInFolding.current = false
  }, [folded])

  useLayoutEffect(() => {
    measure()
    if (typeof ResizeObserver === "undefined") return
    const resize = new ResizeObserver(measure)
    observer.current = resize
    for (const node of Object.values(nodes.current)) {
      if (node) resize.observe(node)
    }
    return () => {
      resize.disconnect()
      observer.current = null
    }
  }, [measure])

  return { folded, headerRef, titleRef, recapRef, editorRef, triggerRef }
}
