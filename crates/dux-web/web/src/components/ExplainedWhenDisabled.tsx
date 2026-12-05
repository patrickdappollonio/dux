import { useLayoutEffect, useRef, useState, type ReactElement } from "react"

import {
  Tooltip,
  TooltipContent,
  TooltipProvider,
  TooltipTrigger,
} from "@/components/ui/tooltip"
import { FOCUS_RING } from "@/lib/focusRing"
import { proseText, renderProse, type Prose } from "@/lib/prose"
import { cn } from "@/lib/utils"

// Keeps a disabled control's tooltip reachable by focus and tap via a permanent wrapper
// (avoiding remounts on toggle) and transfers focus between wrapper and control on state change.
export function ExplainedWhenDisabled({
  disabled,
  hint,
  className,
  disabledClassName,
  children,
}: {
  disabled: boolean
  /** Null shows no hint at all. Prose draws a name in it as the chip. */
  hint: string | Prose | null
  /** The wrapper's own classes, such as a rounding that matches the control. */
  className?: string
  /** Added while disabled, such as the tap area the control's own cannot give. */
  disabledClassName?: string
  children: ReactElement
}) {
  const [hovered, setHovered] = useState(false)
  const [tapped, setTapped] = useState(false)
  // A hint belongs to the state it was opened for: once the control changes
  // state, nobody asked about the new one, so the tooltip closes.
  const [tappedWhile, setTappedWhile] = useState(disabled)
  const stateChanged = tappedWhile !== disabled
  if (stateChanged) {
    setTappedWhile(disabled)
    setTapped(false)
    setHovered(false)
  }
  const open = !stateChanged && (hovered || tapped)
  // Freeze shown text while closing so the fade keeps the old hint; compare by
  // text because a Prose hint is a fresh array on every render.
  const [shown, setShown] = useState(hint)
  if (open && hintWords(shown) !== hintWords(hint)) setShown(hint)

  const wrapperRef = useRef<HTMLSpanElement | null>(null)
  // Whether focus is in here, kept through the blur the browser gives a button
  // as it is disabled, which no person asked for.
  const focusInside = useRef(false)
  // Set while focus is carried across a change of state, which asks nothing,
  // so it opens no hint.
  const carrying = useRef(false)
  useLayoutEffect(() => {
    const wrapper = wrapperRef.current
    if (wrapper === null || !focusInside.current) return
    const active = document.activeElement
    if (active !== document.body && !wrapper.contains(active)) return
    const target = disabled ? wrapper : wrapper.firstElementChild
    if (!(target instanceof HTMLElement) || active === target) return
    carrying.current = true
    target.focus({ preventScroll: true })
    carrying.current = false
  }, [disabled])
  return (
    <TooltipProvider delay={300}>
      <Tooltip
        disabled={hint === null}
        open={open}
        onOpenChange={(next) => {
          if (next && carrying.current) return
          setHovered(next)
          if (!next) setTapped(false)
        }}
      >
        <TooltipTrigger
          render={
            <span
              ref={wrapperRef}
              tabIndex={disabled ? 0 : undefined}
              onFocus={() => {
                focusInside.current = true
              }}
              onBlur={(event) => {
                const lost = event.relatedTarget === null && isDisabled(event.target)
                if (!lost && !event.currentTarget.contains(event.relatedTarget)) {
                  focusInside.current = false
                }
              }}
              onClick={disabled ? () => setTapped(true) : undefined}
              className={cn(
                "inline-flex shrink-0 rounded-md",
                FOCUS_RING,
                className,
                disabled && disabledClassName,
              )}
            />
          }
        >
          {children}
        </TooltipTrigger>
        <TooltipContent side="top">{drawHint(open ? hint : shown)}</TooltipContent>
      </Tooltip>
    </TooltipProvider>
  )
}

function hintWords(hint: string | Prose | null): string | null {
  return hint === null || typeof hint === "string" ? hint : proseText(hint)
}

function drawHint(hint: string | Prose | null) {
  return hint === null || typeof hint === "string" ? hint : renderProse(hint)
}

function isDisabled(el: EventTarget): boolean {
  return el instanceof HTMLButtonElement && el.disabled
}
