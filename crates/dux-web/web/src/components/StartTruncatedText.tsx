import { useEffect, useRef, useState } from "react"

import { MatchHighlight } from "@/components/MatchHighlight"
import { SimpleTooltip } from "@/components/SimpleTooltip"
import { isTruncated } from "@/hooks/use-truncated"
import type { CharRange } from "@/lib/searchMatch"
import { cn } from "@/lib/utils"

const NO_MATCHES: readonly CharRange[] = []

/** Single-line text that ellipsizes at the start so the tail stays visible.
 * `tooltip` reveals clipped text on hover/focus; `matches` highlights ranges. */
export function StartTruncatedText({
  text,
  className,
  tooltip = false,
  matches = NO_MATCHES,
}: {
  text: string
  className?: string
  tooltip?: boolean
  matches?: readonly CharRange[]
}) {
  return tooltip ? (
    <ClippedHint text={text} className={className} matches={matches} />
  ) : (
    startTruncatedBox(text, matches, className)
  )
}

// A plain element rather than a component, so the tooltip trigger that renders
// it can hand the span its own props and ref directly.
function startTruncatedBox(
  text: string,
  matches: readonly CharRange[],
  className?: string,
  boxRef?: React.Ref<HTMLSpanElement>,
) {
  return (
    <span
      ref={boxRef}
      data-truncate="start"
      className={cn("min-w-0 truncate text-left [direction:rtl]", className)}
    >
      {/* Isolate LTR so RTL clipping does not reorder leading "/" or ".". */}
      <bdi dir="ltr">
        <MatchHighlight text={text} ranges={matches} />
      </bdi>
    </span>
  )
}

// Measure clipping on hover/focus rather than per-row observers, and follow
// the enclosing focusable control so the text adds no tab stop.
function ClippedHint({
  text,
  className,
  matches,
}: {
  text: string
  className?: string
  matches: readonly CharRange[]
}) {
  const boxRef = useRef<HTMLSpanElement>(null)
  const [open, setOpen] = useState(false)

  useEffect(() => {
    const box = boxRef.current
    const host = box?.parentElement?.closest<HTMLElement>(
      "button, a[href], [tabindex]",
    )
    if (!box || !host) return
    const onFocus = () => {
      if (focusIsVisible(host) && isTruncated(box)) setOpen(true)
    }
    const onBlur = () => setOpen(false)
    host.addEventListener("focus", onFocus)
    host.addEventListener("blur", onBlur)
    return () => {
      host.removeEventListener("focus", onFocus)
      host.removeEventListener("blur", onBlur)
    }
  }, [])

  return (
    <SimpleTooltip
      content={text}
      open={open}
      onOpenChange={(next) => {
        const box = boxRef.current
        setOpen(next && box !== null && isTruncated(box))
      }}
    >
      {startTruncatedBox(text, matches, className, boxRef)}
    </SimpleTooltip>
  )
}

// Gate on `:focus-visible` so pointer clicks on the host button do not flash the tooltip.
function focusIsVisible(el: HTMLElement): boolean {
  try {
    return el.matches(":focus-visible")
  } catch {
    return true
  }
}
