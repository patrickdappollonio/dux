import type { Ref } from "react"

import type { StateWord } from "@/lib/flatList"
import { cn } from "@/lib/utils"

// Key on `word.label` to replay the swap fade; pass `useWorkingPulseAnchor`'s
// ref to sync with a bouncing glyph. Pulse replaces fade (both set CSS animation).
export function RowStateWord({
  word,
  working,
  ref,
}: {
  word: StateWord
  working: boolean
  ref?: Ref<HTMLSpanElement>
}) {
  return (
    <span
      ref={ref}
      className={cn(
        "shrink-0 font-medium",
        working
          ? "motion-safe:animate-working-pulse"
          : "motion-safe:animate-state-word",
        word.className,
      )}
    >
      {word.label}
      {working ? <span aria-hidden className="working-dots" /> : null}
    </span>
  )
}
