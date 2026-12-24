import { useCallback, useLayoutEffect, useRef } from "react"

/** Popups that take focus and Escape for themselves. */
export const POPUP_LAYER = '[role="dialog"], [role="alertdialog"], [role="menu"]'

// Tracks the last interactive control outside popups so dialogs opened from ephemeral menu items can restore focus.
// Listens to `pointerdown` as well as `focusin` because Safari taps do not move focus.
const CONTROL = 'button, a[href], input, textarea, select, [tabindex]:not([tabindex="-1"])'
let lastControl: HTMLElement | null = null

function noteControl(event: Event): void {
  if (!(event.target instanceof Element) || event.target.closest(POPUP_LAYER)) return
  const control = event.target.closest(CONTROL)
  if (control instanceof HTMLElement) lastControl = control
}

// Some store tests replace `document` with an object that takes no listeners.
if (typeof document !== "undefined" && typeof document.addEventListener === "function") {
  document.addEventListener("pointerdown", noteControl, true)
  document.addEventListener("focusin", noteControl, true)
}

export function lastPageControl(): HTMLElement | null {
  return lastControl
}

/** Wraps a controlled dialog/sheet `onOpenChangeComplete` to restore focus to the last page
 * control when base-ui leaves focus on `document.body` (e.g. after an ephemeral menu trigger unmounts). */
export function useFocusFallback(
  open: boolean | undefined,
  onOpenChangeComplete: ((open: boolean) => void) | undefined,
): (open: boolean) => void {
  const opener = useRef<HTMLElement | null>(null)

  useLayoutEffect(() => {
    if (open) opener.current = lastControl
  }, [open])

  return useCallback(
    (next: boolean) => {
      onOpenChangeComplete?.(next)
      if (next) return
      const target = opener.current
      // Two frames: base-ui reports the close before React has unmounted the
      // popup, and hands focus back only after that.
      requestAnimationFrame(() =>
        requestAnimationFrame(() => {
          const active = document.activeElement
          if (active !== null && active !== document.body) return
          if (document.querySelector(POPUP_LAYER) !== null) return
          if (target?.isConnected) target.focus()
        }),
      )
    },
    [onOpenChangeComplete],
  )
}
