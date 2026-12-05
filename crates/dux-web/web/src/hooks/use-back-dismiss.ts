import { useEffect, useRef, useState, type RefObject } from "react"

import { registerModal } from "@/lib/modalHistory"

// How often a modal that refused the browser's Back is asked to close again.
const DISMISS_RETRY_MS = 200

interface Closable {
  close: () => void
}

interface RootOpenProps<Details extends { isCanceled: boolean }, Actions extends Closable> {
  open?: boolean
  defaultOpen?: boolean
  onOpenChange?: (open: boolean, details: Details) => void
  actionsRef?: RefObject<Actions | null>
}

/** Registers an open base-ui modal with `modalHistory` so browser Back closes
 * it imperatively; returns replacement `actionsRef` and `onOpenChange` props.
 * @param onBack Overrides imperative close; return true to keep open and keep the history entry.
 * @param onBackStep Handles Back when the modal has no history entry; return true if handled in-place.
 */
export function useBackDismiss<
  Details extends { isCanceled: boolean },
  Actions extends Closable,
>(
  props: RootOpenProps<Details, Actions>,
  enabled = true,
  onBack?: () => boolean,
  onBackStep?: () => boolean,
): {
  actionsRef: RefObject<Actions | null>
  onOpenChange: (open: boolean, details: Details) => void
} {
  const { open, defaultOpen, onOpenChange, actionsRef: callerRef } = props
  const localRef = useRef<Actions | null>(null)
  const actionsRef = callerRef ?? localRef
  const [uncontrolledOpen, setUncontrolledOpen] = useState(defaultOpen ?? false)
  const isOpen = open ?? uncontrolledOpen
  const answer = useRef(onBack)
  const stepAnswer = useRef(onBackStep)
  useEffect(() => {
    answer.current = onBack
    stepAnswer.current = onBackStep
  })

  useEffect(() => {
    if (!isOpen || !enabled) return
    let retry: ReturnType<typeof setInterval> | null = null
    const unregister = registerModal(() => {
      if (answer.current) return answer.current()
      actionsRef.current?.close()
      // Busy modals (e.g. Settings mid-write) refuse close(); retry until the
      // modal closes and effect cleanup clears the interval.
      retry ??= setInterval(() => actionsRef.current?.close(), DISMISS_RETRY_MS)
    }, () => stepAnswer.current?.() ?? false)
    return () => {
      if (retry !== null) clearInterval(retry)
      unregister()
    }
  }, [isOpen, enabled, actionsRef])

  const handleOpenChange = (next: boolean, details: Details) => {
    onOpenChange?.(next, details)
    if (!details.isCanceled) setUncontrolledOpen(next)
  }
  return { actionsRef, onOpenChange: handleOpenChange }
}
