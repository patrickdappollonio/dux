import { useEffect, useLayoutEffect, useRef } from "react"
import { Toaster as Sonner, type ToasterProps } from "sonner"

import { useIsMobile } from "@/hooks/use-mobile"
import { CircleCheckIcon, InfoIcon, TriangleAlertIcon, OctagonXIcon, Loader2Icon } from "lucide-react"

// Named explicitly because sonner splits "bottom-center" and ignores sideways
// swipes by default; vertical swipe only pushes the toast off its anchor edge.
export const TOAST_SWIPE_DIRECTIONS: ToasterProps["swipeDirections"] = [
  "bottom",
  "left",
  "right",
]

export const TOAST_SWIPE_DIRECTIONS_TOP: ToasterProps["swipeDirections"] = [
  "top",
  "left",
  "right",
]

// Toaster is fixed outside the shell's safe-area padding; both offset and
// mobileOffset use these because sonner switches to mobileOffset at 600px.
const TOAST_TOP_VAR = "--dux-toast-top"
const TOAST_CHROME_GAP = 8
const TOAST_CHROME_POLL_MS = 250
const TOP_INSET = `var(${TOAST_TOP_VAR}, calc(env(safe-area-inset-top) + 1rem))`
const BOTTOM_INSET = "calc(env(safe-area-inset-bottom) + 2.5rem)"

// Selector for phone top-chrome elements that top-anchored toasts clear.
const TOP_CHROME = "[data-toast-clear]"
const COVER = '[data-slot="dialog-content"][data-presentation="cover"]:not([data-closed])'
// Max gap (px) between stacked top-chrome rows still treated as contiguous.
const TOAST_CHROME_JOIN = 16

/** Min clearance (px) below phone top chrome before anchoring at the top:
 * 34px padding/border + 40px action button + 16px bottom margin. */
export const TOAST_MIN_ROOM_PX = 34 + 40 + 16

/** Top offset (px) below phone chrome, or null to anchor at the viewport top. */
export function phoneToastTop(
  chromeBottom: number,
  viewportHeight: number,
  bottomInset: number,
): number | null {
  if (chromeBottom <= 0) return null
  const top = Math.ceil(chromeBottom) + TOAST_CHROME_GAP
  return viewportHeight - top - bottomInset >= TOAST_MIN_ROOM_PX ? top : null
}

// Polls while a toast is visible because chrome height changes emit no event
// here; measures only chrome contiguous from the top safe-area edge.
function useClearTopChrome(section: React.RefObject<HTMLElement | null>, active: boolean): void {
  useEffect(() => {
    const el = section.current
    if (!active || !el) return
    const notch = document.createElement("div")
    notch.setAttribute("aria-hidden", "true")
    notch.style.cssText =
      "position:fixed;top:0;left:0;width:0;height:0;padding:env(safe-area-inset-top) 0 env(safe-area-inset-bottom);visibility:hidden;pointer-events:none"
    document.body.append(notch)
    let poll: ReturnType<typeof setInterval> | undefined
    const measure = () => {
      if (el.querySelector("[data-sonner-toast]") === null) {
        clearInterval(poll)
        poll = undefined
        return
      }
      poll ??= setInterval(measure, TOAST_CHROME_POLL_MS)
      // A cover modal hides the page chrome beneath it, so measure only its own.
      const cover = [...document.querySelectorAll<HTMLElement>(COVER)].at(-1)
      const boxes = [...(cover ?? document).querySelectorAll<HTMLElement>(TOP_CHROME)]
        .filter((chrome) => !chrome.closest("[inert]"))
        .map((chrome) => chrome.getBoundingClientRect())
        .filter((box) => box.height > 0 && box.bottom > 0)
        .sort((a, b) => a.top - b.top)
      const insets = getComputedStyle(notch)
      let edge = parseFloat(insets.paddingTop) || 0
      let bottom = 0
      for (const box of boxes) {
        if (box.top > edge + (bottom > 0 ? TOAST_CHROME_JOIN : 1)) break
        bottom = Math.max(bottom, box.bottom)
        edge = bottom
      }
      const top = phoneToastTop(bottom, window.innerHeight, parseFloat(insets.paddingBottom) || 0)
      if (top !== null) el.style.setProperty(TOAST_TOP_VAR, `${top}px`)
      else el.style.removeProperty(TOAST_TOP_VAR)
    }
    measure()
    const arrivals = new MutationObserver(measure)
    arrivals.observe(el, { childList: true, subtree: true })
    window.addEventListener("resize", measure)
    return () => {
      clearInterval(poll)
      arrivals.disconnect()
      window.removeEventListener("resize", measure)
      notch.remove()
      el.style.removeProperty(TOAST_TOP_VAR)
    }
  }, [section, active])
}

export function toastPlacement(isMobile: boolean): {
  position: NonNullable<ToasterProps["position"]>
  offset: NonNullable<ToasterProps["offset"]>
  mobileOffset?: ToasterProps["mobileOffset"]
  swipeDirections: ToasterProps["swipeDirections"]
} {
  if (isMobile) {
    return {
      position: "top-center",
      offset: { top: TOP_INSET },
      mobileOffset: { top: TOP_INSET },
      swipeDirections: TOAST_SWIPE_DIRECTIONS_TOP,
    }
  }
  return {
    position: "bottom-center",
    offset: { bottom: BOTTOM_INSET },
    mobileOffset: { bottom: BOTTOM_INSET },
    swipeDirections: TOAST_SWIPE_DIRECTIONS,
  }
}

const TONE_COLOR = {
  success: "text-dux-success",
  info: "text-dux-info",
  warning: "text-dux-warning",
  error: "text-destructive",
} as const

// The loading spinner stays muted: in progress is not a severity.
const TONE_ICON = {
  success: `size-4 ${TONE_COLOR.success}`,
  info: `size-4 ${TONE_COLOR.info}`,
  warning: `size-4 ${TONE_COLOR.warning}`,
  error: `size-4 ${TONE_COLOR.error}`,
  loading: "size-4 animate-spin text-muted-foreground",
} as const

/** CSS-driven countdown bar synced to sonner's pause state (`index.css`),
 * plus a height watcher that invokes `onStaleHeight` when content reflows. */
export function ToastCountdown({
  tone,
  ms,
  onStaleHeight,
}: {
  tone: string
  ms: number | null
  onStaleHeight?: (remainingMs: number | null) => void
}) {
  // An unknown tone is raised as a success, so it drains in the success color.
  const color = TONE_COLOR[tone as keyof typeof TONE_COLOR] ?? TONE_COLOR.success
  const fillRef = useRef<HTMLSpanElement>(null)
  const anchorRef = useRef<HTMLSpanElement>(null)
  useToastHeightWatch(anchorRef, () => {
    if (!onStaleHeight) return
    if (ms === null) {
      onStaleHeight(null)
      return
    }
    const drained = fillRef.current?.getAnimations?.()[0]?.currentTime
    onStaleHeight(Math.max(0, ms - Number(drained ?? 0)))
  })
  useLayoutEffect(() => {
    const fill = fillRef.current
    if (!fill || typeof fill.getAnimations !== "function") return
    const anchor = () => {
      // CSS animations wait for paint while sonner starts its timer on commit;
      // getAnimations() flushes style so pending runs anchor to commit time.
      for (const animation of fill.getAnimations()) {
        if (animation.playState !== "running" || !animation.pending) continue
        const drained = Number(animation.currentTime ?? 0)
        animation.startTime = performance.now() - drained
      }
    }
    anchor()
    const observer = new MutationObserver(anchor)
    const toast = fill.closest("[data-sonner-toast]")
    const section = fill.closest("section")
    if (toast) observer.observe(toast, { attributeFilter: ["data-expanded"] })
    if (section) {
      observer.observe(section, { attributeFilter: ["data-dux-pressed", "data-dux-hidden"] })
    }
    return () => observer.disconnect()
  }, [])
  // Keeps a mounted anchor node inside the toast for the height watch.
  if (ms === null) return <span ref={anchorRef} aria-hidden hidden />
  return (
    <span ref={anchorRef} aria-hidden className="dux-toast-drain">
      <span
        ref={fillRef}
        className={`dux-toast-drain-fill bg-current ${color}`}
        style={
          {
            "--dux-drain-ms": `${ms}ms`,
            "--dux-drain-steps": Math.max(1, Math.round(ms / 1000)),
          } as React.CSSProperties
        }
      />
    </span>
  )
}

// Detects height drift after sonner's initial measure (e.g. font load or wrap);
// skips CSS-scaled toasts (rect width != offsetWidth) and rechecks on transitionend.
function useToastHeightWatch(anchor: React.RefObject<HTMLElement | null>, stale: () => void) {
  const staleRef = useRef(stale)
  useLayoutEffect(() => {
    staleRef.current = stale
  })
  useEffect(() => {
    const toast = anchor.current?.closest<HTMLElement>("[data-sonner-toast]")
    if (!toast) return
    const check = () => {
      if (toast.dataset.mounted !== "true" || toast.dataset.removed === "true") return
      if (Math.abs(toast.getBoundingClientRect().width - toast.offsetWidth) >= 1) return
      const measured = parseFloat(toast.style.getPropertyValue("--initial-height"))
      if (!Number.isFinite(measured)) return
      if (Math.abs(naturalHeight(toast) - measured) > 0.5) staleRef.current()
    }
    const attributes = new MutationObserver(check)
    attributes.observe(toast, { attributeFilter: ["data-front", "data-expanded", "data-mounted"] })
    const resizes = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(check)
    const content = toast.querySelector("[data-content]")
    if (content) resizes?.observe(content)
    toast.addEventListener("transitionend", check)
    return () => {
      toast.removeEventListener("transitionend", check)
      attributes.disconnect()
      resizes?.disconnect()
    }
  }, [anchor])
}

// Temporarily frees height to match how sonner measures --initial-height.
function naturalHeight(toast: HTMLElement): number {
  const height = toast.style.height
  toast.style.height = "auto"
  const natural = toast.getBoundingClientRect().height
  toast.style.height = height
  return natural
}

/** Above sonner's default of 3 so multi-step keyed statuses stay visible. */
export const VISIBLE_TOASTS_DESKTOP = 5

/** Matches sonner's default of 3 because phone toasts overlay the terminal. */
export const VISIBLE_TOASTS_MOBILE = 3

// Subtracts 34px (16px padding + 1px border per side); TOP_INSET is inlined
// literally so Tailwind's static class scanner emits the arbitrary value.
function toastTextCap(isMobile: boolean): string {
  return isMobile
    ? "max-h-[min(calc(75dvh-34px),calc(100dvh-var(--dux-toast-top,calc(env(safe-area-inset-top)+1rem))-env(safe-area-inset-bottom)-1rem-34px))]"
    : "max-h-[min(12rem,40vh)]"
}

const Toaster = ({ ...props }: ToasterProps) => {
  const isMobile = useIsMobile()
  // Crossing the breakpoint remounts sonner's per-position list and restarts timers.
  const placement = toastPlacement(isMobile)
  // Mirrors sonner's unexposed press/hidden pause state onto the section, blocks
  // non-touch swipes so text stays selectable, and replays missed pointerups.
  const sectionRef = useRef<HTMLElement>(null)
  useClearTopChrome(sectionRef, isMobile)
  useEffect(() => {
    const section = sectionRef.current
    if (!section) return
    const lists = () => section.querySelectorAll("[data-sonner-toaster]")
    type Press = { toast: HTMLElement | null; pointerType: string; pointerId: number }
    // The press on the stack in progress, from its pointerdown until it ends.
    let down: Press | null = null
    // A release held back while a selection lies in the stack.
    let held: Press | null = null
    const zeroSwipe = (toast: HTMLElement | null) => {
      toast?.style.setProperty("--swipe-amount-x", "0px")
      toast?.style.setProperty("--swipe-amount-y", "0px")
    }
    // Mirrors sonner's list handler, which ignores non-dismissible toasts.
    const press = (e: PointerEvent) => {
      const target = e.target instanceof HTMLElement ? e.target : null
      down = {
        toast: target?.closest<HTMLElement>("[data-sonner-toast]") ?? null,
        pointerType: e.pointerType,
        pointerId: e.pointerId,
      }
      section.toggleAttribute("data-dux-selecting", e.pointerType !== "touch")
      if (target?.dataset.dismissible === "false") return
      section.setAttribute("data-dux-pressed", "")
    }
    const moved = (e: PointerEvent) => {
      if (down && down.pointerType !== "touch" && e.pointerType !== "touch") zeroSwipe(down.toast)
    }
    const selectionInside = () => {
      const selection = document.getSelection()
      if (!selection || selection.isCollapsed) return false
      return section.contains(selection.anchorNode) || section.contains(selection.focusNode)
    }

    // Active page pointers; replayed pointerups wait until all are released.
    const pointersDown = new Set<number>()
    const replayed = new WeakSet<Event>()
    let queued: Press[] = []
    let sendTimer: ReturnType<typeof setTimeout> | undefined
    // Touch/detached releases target the lists only (a toast-level pointerup would
    // trigger sonner's swipe check on leftover touch offset); mouse/pen targets the toast.
    const deliver = ({ toast, pointerType, pointerId }: Press) => {
      const init = { bubbles: true, cancelable: true, pointerType, pointerId }
      const targets = pointerType !== "touch" && toast?.isConnected ? [toast] : [...lists()]
      for (const to of targets) {
        const up = new PointerEvent("pointerup", init)
        replayed.add(up)
        to.dispatchEvent(up)
      }
    }
    const sendWhenFree = () => {
      clearTimeout(sendTimer)
      if (queued.length === 0 || pointersDown.size > 0) return
      sendTimer = setTimeout(() => {
        if (pointersDown.size > 0) return
        const releases = queued
        queued = []
        releases.forEach(deliver)
      }, 0)
    }
    const send = (release: Press) => {
      queued.push(release)
      sendWhenFree()
    }
    const hold = (release: Press) => {
      held = release
      down = null
    }
    const endUnheard = (release: Press) => {
      if (release.pointerType !== "touch") zeroSwipe(release.toast)
      if (selectionInside()) hold(release)
      else {
        down = null
        send(release)
      }
    }

    let leaveTimer: ReturnType<typeof setTimeout> | undefined
    const tellPointerLeft = () => {
      clearTimeout(leaveTimer)
      leaveTimer = setTimeout(() => {
        if (section.matches(":hover")) return
        for (const list of lists()) {
          list.dispatchEvent(new MouseEvent("mouseout", { bubbles: true, relatedTarget: document.body }))
        }
      }, 0)
    }
    const ended = (pointerType: string) => {
      section.removeAttribute("data-dux-selecting")
      section.removeAttribute("data-dux-pressed")
      if (pointerType !== "touch") tellPointerLeft()
    }
    const release = (e: PointerEvent) => {
      if (replayed.has(e)) {
        ended(e.pointerType)
        return
      }
      const pressed = down
      if (!pressed || pressed.pointerId !== e.pointerId) return
      if (pressed.pointerType !== "touch") zeroSwipe(pressed.toast)
      if (selectionInside()) {
        e.stopPropagation()
        // Keep data-dux-selecting until hand-over so sonner's swiped state does not block copying.
        hold({ ...pressed, toast: e.target instanceof HTMLElement ? e.target : pressed.toast })
        return
      }
      down = null
      ended(e.pointerType)
    }
    const handOver = () => {
      const release = held
      if (!release || selectionInside()) return
      held = null
      send(release)
    }

    const pagePressed = (e: PointerEvent) => {
      pointersDown.add(e.pointerId)
      clearTimeout(sendTimer)
      if (!held) return
      if (e.target instanceof Node && section.contains(e.target)) held = null
      else {
        send(held)
        held = null
      }
    }
    const pageReleased = (e: PointerEvent) => {
      if (replayed.has(e)) return
      pointersDown.delete(e.pointerId)
      const pressed = down
      if (pressed && pressed.pointerId === e.pointerId) {
        const onStack = e.target instanceof Node && section.contains(e.target)
        if (e.type === "pointercancel" || !onStack) endUnheard(pressed)
      }
      sendWhenFree()
    }
    const dragStarted = () => {
      if (down) endUnheard(down)
    }
    const dragEnded = () => {
      // A native drag swallows the release of the press that began it.
      pointersDown.clear()
      sendWhenFree()
    }
    const removals = new MutationObserver(handOver)
    removals.observe(section, { childList: true, subtree: true })
    const visibility = () => section.toggleAttribute("data-dux-hidden", document.hidden)
    visibility()
    window.addEventListener("pointerdown", pagePressed, true)
    window.addEventListener("pointerup", pageReleased, true)
    window.addEventListener("pointercancel", pageReleased, true)
    window.addEventListener("dragend", dragEnded, true)
    section.addEventListener("pointerdown", press)
    document.addEventListener("pointermove", moved)
    section.addEventListener("pointerup", release, true)
    document.addEventListener("dragstart", dragStarted, true)
    document.addEventListener("selectionchange", handOver)
    document.addEventListener("visibilitychange", visibility)
    return () => {
      clearTimeout(leaveTimer)
      clearTimeout(sendTimer)
      removals.disconnect()
      window.removeEventListener("pointerdown", pagePressed, true)
      window.removeEventListener("pointerup", pageReleased, true)
      window.removeEventListener("pointercancel", pageReleased, true)
      window.removeEventListener("dragend", dragEnded, true)
      section.removeEventListener("pointerdown", press)
      document.removeEventListener("pointermove", moved)
      section.removeEventListener("pointerup", release, true)
      document.removeEventListener("dragstart", dragStarted, true)
      document.removeEventListener("selectionchange", handOver)
      document.removeEventListener("visibilitychange", visibility)
    }
  }, [])
  return (
    <Sonner
      ref={sectionRef}
      theme="dark"
      visibleToasts={isMobile ? VISIBLE_TOASTS_MOBILE : VISIBLE_TOASTS_DESKTOP}
      className="toaster group"
      {...placement}
      closeButton
      icons={{
        success: (
          <CircleCheckIcon className={TONE_ICON.success} />
        ),
        info: (
          <InfoIcon className={TONE_ICON.info} />
        ),
        warning: (
          <TriangleAlertIcon className={TONE_ICON.warning} />
        ),
        error: (
          <OctagonXIcon className={TONE_ICON.error} />
        ),
        loading: (
          <Loader2Icon className={TONE_ICON.loading} />
        ),
      }}
      style={
        {
          "--normal-bg": "var(--popover)",
          "--normal-text": "var(--popover-foreground)",
          "--normal-border": "var(--border)",
          "--border-radius": "var(--radius)",
        } as React.CSSProperties
      }
      toastOptions={{
        classNames: {
          // allow-select overrides the page's blanket user-select: none.
          toast: "cn-toast allow-select",
          // touch-none stops the scroll container from cancelling sonner's swipe
          // pointer stream; overflow-x-hidden prevents auto horizontal scroll.
          title: `${toastTextCap(isMobile)} overflow-x-hidden overflow-y-auto overscroll-contain touch-none`,
          // display: contents prevents the ToastCountdown slot from adding a flex gap.
          description: "contents",
        },
      }}
      {...props}
    />
  )
}

export { Toaster }
