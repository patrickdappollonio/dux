import type * as React from "react"
import { useCallback, useEffect, useMemo, useRef, useState } from "react"

const OPEN_DELAY_MS = 150
const CLOSE_DELAY_MS = 300

// Portaled Base UI menus signal openness on their trigger via data-popup-open
// (aria-expanded is unreliable); aria-haspopup excludes tooltip triggers.
const OPEN_MENU = "[aria-haspopup][data-popup-open]"

// An overlay outside the panel that owns its own Escape.
const OVERLAY = '[role="dialog"], [role="alertdialog"], [role="menu"]'

function menuOpenIn(panel: HTMLElement | null): boolean {
  return panel?.querySelector(OPEN_MENU) != null
}

function panelInUse(panel: HTMLElement | null): boolean {
  if (!panel) return false
  if (menuOpenIn(panel)) return true
  const active = document.activeElement
  return (
    active instanceof HTMLElement &&
    panel.contains(active) &&
    (active.matches("input, textarea") || active.isContentEditable)
  )
}

/** Floats the expanded sidebar over the page when a mouse hovers the collapsed rail
 *  or `show` is called, without changing the collapsed state. */
export function useSidebarFloat(enabled: boolean) {
  const [open, setOpen] = useState(false)
  if (!enabled && open) setOpen(false)
  const openNow = useRef(open)
  // Opened by press rather than hover: stays open on pointer leave because
  // opening hides the button that was pressed.
  const pinned = useRef(false)
  useEffect(() => {
    openNow.current = open
    if (!open) pinned.current = false
  }, [open])

  // The panel element, as state: the listeners below attach to it once it exists.
  const [panel, setPanel] = useState<HTMLDivElement | null>(null)
  const openTimer = useRef<number | undefined>(undefined)
  // An opening is waiting out the hover delay.
  const pending = useRef(false)
  const closeTimer = useRef<number | undefined>(undefined)
  // Whether the mouse is over the panel (the rail is inside it).
  const inside = useRef(false)
  // After a deliberate close or cancel with the mouse still over the rail, the
  // icon under it would reopen the panel; it waits for the pointer to leave first.
  const suppressed = useRef(false)

  const cancelOpening = useCallback(() => {
    pending.current = false
    window.clearTimeout(openTimer.current)
  }, [])

  const clearTimers = useCallback(() => {
    cancelOpening()
    window.clearTimeout(closeTimer.current)
  }, [cancelOpening])

  const close = useCallback(() => {
    clearTimers()
    suppressed.current = inside.current
    setOpen(false)
  }, [clearTimers])

  const show = useCallback(() => {
    clearTimers()
    suppressed.current = false
    pinned.current = true
    setOpen(true)
  }, [clearTimers])

  const scheduleClose = useCallback(() => {
    window.clearTimeout(closeTimer.current)
    closeTimer.current = window.setTimeout(() => {
      if (pinned.current || inside.current || panelInUse(panel)) return
      setOpen(false)
    }, CLOSE_DELAY_MS)
  }, [panel])

  const iconHover = useMemo(
    () => ({
      onPointerEnter(event: React.PointerEvent) {
        if (!enabled || event.pointerType !== "mouse" || suppressed.current) {
          return
        }
        window.clearTimeout(openTimer.current)
        pending.current = true
        openTimer.current = window.setTimeout(() => {
          pending.current = false
          setOpen(true)
        }, OPEN_DELAY_MS)
      },
      onPointerLeave: cancelOpening,
    }),
    [enabled, cancelOpening],
  )

  // Native DOM listeners ignore portaled menus, so leaving into a menu marks
  // the pointer outside and lets the menu close trigger the leave delay.
  useEffect(() => {
    if (!enabled || !panel) return
    inside.current = false
    suppressed.current = false
    const onEnter = (event: PointerEvent) => {
      if (event.pointerType !== "mouse") return
      inside.current = true
      window.clearTimeout(closeTimer.current)
      // Closed but still folding away (laid out floating until the fold ends):
      // the pointer caught it on the way out, so it unfolds again from there.
      if (!openNow.current && panel.closest("[data-floating]")) {
        cancelOpening()
        setOpen(true)
      }
    }
    const onLeave = (event: PointerEvent) => {
      if (event.pointerType !== "mouse") return
      inside.current = false
      suppressed.current = false
      cancelOpening()
      scheduleClose()
    }
    // Captured on window and stopped here so Escape never reaches a focused
    // terminal or compose box (where ESC can interrupt the running agent).
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return
      if (pending.current) {
        cancelOpening()
        suppressed.current = true
      } else if (openNow.current) {
        if (menuOpenIn(panel)) return
        const target = event.target
        if (
          target instanceof Element &&
          !panel.contains(target) &&
          target.closest(OVERLAY)
        ) {
          return
        }
        close()
      } else {
        return
      }
      event.preventDefault()
      event.stopPropagation()
    }
    panel.addEventListener("pointerenter", onEnter)
    panel.addEventListener("pointerleave", onLeave)
    window.addEventListener("keydown", onKeyDown, true)
    return () => {
      panel.removeEventListener("pointerenter", onEnter)
      panel.removeEventListener("pointerleave", onLeave)
      window.removeEventListener("keydown", onKeyDown, true)
      clearTimers()
    }
  }, [enabled, panel, scheduleClose, clearTimers, cancelOpening, close])

  useEffect(() => {
    if (!open || !panel) return
    const onPointerDown = (event: PointerEvent) => {
      if (event.target instanceof Node && panel.contains(event.target)) return
      if (!menuOpenIn(panel)) close()
    }
    const onSettled = () => {
      if (!inside.current) scheduleClose()
    }
    const observer = new MutationObserver(onSettled)
    observer.observe(panel, {
      subtree: true,
      attributes: true,
      attributeFilter: ["data-popup-open"],
    })
    document.addEventListener("pointerdown", onPointerDown, true)
    panel.addEventListener("focusout", onSettled)
    return () => {
      observer.disconnect()
      document.removeEventListener("pointerdown", onPointerDown, true)
      panel.removeEventListener("focusout", onSettled)
    }
  }, [open, panel, close, scheduleClose])

  return { open, attachPanel: setPanel, iconHover, show, close }
}
