import type * as React from "react"

import { SimpleTooltip } from "@/components/SimpleTooltip"
import type { TooltipContent } from "@/components/ui/tooltip"

// Fill matches ATTENTION_DOT_FILL in lib/favicon.ts (canvas cannot read Tailwind classes).
export function AttentionDot({
  withTooltip = true,
  side,
}: {
  withTooltip?: boolean
  side?: React.ComponentProps<typeof TooltipContent>["side"]
}) {
  const dot = (
    <span
      aria-label="Needs attention"
      className="size-2 shrink-0 rounded-full bg-cyan-100 motion-safe:animate-attention-pulse motion-reduce:animate-none"
    />
  )
  if (!withTooltip) return dot
  return (
    <SimpleTooltip content="Needs attention" side={side}>
      {dot}
    </SimpleTooltip>
  )
}
