import { REDUCED_MOTION_QUERY } from "@/hooks/use-reduced-motion"

/** Scrolls the tab holding a keyboard-focused target fully into view;
 * clicks land on visible tabs while native focus scrolling leaves tabs clipped. */
export function scrollFocusedTabIntoView(target: EventTarget) {
  if (!(target instanceof Element) || !target.matches(":focus-visible")) return
  const tab = target.closest('[role="tab"]')
  if (tab === null) return
  const reduced =
    typeof window.matchMedia === "function" && window.matchMedia(REDUCED_MOTION_QUERY).matches
  tab.scrollIntoView?.({ block: "nearest", inline: "nearest", behavior: reduced ? "auto" : "smooth" })
}

/** Moves focus to the previous or next tab pill so arrows do not scroll the
 * strip sideways; ignores events bubbled from a tab's `⋯` menu. */
export function focusAdjacentTab(event: React.KeyboardEvent<HTMLElement>) {
  if (event.target !== event.currentTarget) return
  if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return
  if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return
  const strip = event.currentTarget.parentElement
  if (strip === null) return
  const tabs = Array.from(strip.querySelectorAll<HTMLElement>(':scope > [role="tab"]'))
  const at = tabs.indexOf(event.currentTarget)
  if (at === -1) return
  event.preventDefault()
  tabs[at + (event.key === "ArrowRight" ? 1 : -1)]?.focus()
}
