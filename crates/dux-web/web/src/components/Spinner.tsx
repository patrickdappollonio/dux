import { Loader2 } from "lucide-react"
import type { ReactNode } from "react"

import { cn } from "@/lib/utils"

// Decorative loading ring. Inherits text color and freezes under reduced motion.

const TONES = {
  current: "",
  muted: "text-muted-foreground",
  primary: "text-primary",
} as const

export type SpinnerTone = keyof typeof TONES

const RING_SIZES = {
  xs: "size-3",
  sm: "size-3.5",
  md: "size-4",
  lg: "size-5",
} as const

export type RingSize = keyof typeof RING_SIZES

export function Spinner({ size, tone = "current" }: { size: RingSize; tone?: SpinnerTone }) {
  return (
    <Loader2
      aria-hidden="true"
      className={cn("shrink-0 motion-safe:animate-spin", RING_SIZES[size], TONES[tone])}
    />
  )
}

// Muted inline spinner paired with loading text; callers own outer spacing.
// Set `announce` to mark the text `role="status"` when it appears unsolicited.
export function LoadingSentence({
  size,
  announce = false,
  children,
}: {
  size: "sm" | "xs"
  announce?: boolean
  children: ReactNode
}) {
  return (
    <span
      className={cn(
        "flex items-center gap-2 text-muted-foreground",
        size === "sm" ? "text-sm" : "text-xs",
      )}
    >
      <Spinner size={size === "sm" ? "md" : "sm"} />
      <span role={announce ? "status" : undefined}>{children}</span>
    </span>
  )
}
