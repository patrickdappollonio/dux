import { Loader2 } from "lucide-react"
import { useEffect, useState, type ReactNode } from "react"

import { usePrefersReducedMotion } from "@/hooks/use-reduced-motion"
import {
  GLYPH_SPINNER_CLASS,
  SPINNER_FRAMES,
  SPINNER_FRAME_MS,
} from "@/lib/spinnerFrames"
import { cn } from "@/lib/utils"

// Decorative loading indicator: `glyph` for inline text arcs or `ring` for
// icon slots. Inherits text color and freezes under reduced motion.

const TONES = {
  current: "",
  muted: "text-muted-foreground",
  primary: "text-primary",
} as const

export type SpinnerTone = keyof typeof TONES

const GLYPH_SIZES = {
  text: "",
  lg: "text-lg",
} as const

const RING_SIZES = {
  xs: "size-3",
  sm: "size-3.5",
  md: "size-4",
  lg: "size-5",
} as const

export type RingSize = keyof typeof RING_SIZES

export type SpinnerProps =
  | { kind: "glyph"; size: keyof typeof GLYPH_SIZES; tone?: SpinnerTone }
  | { kind: "ring"; size: RingSize; tone?: SpinnerTone }

export function Spinner(props: SpinnerProps) {
  const tone = TONES[props.tone ?? "current"]
  if (props.kind === "glyph") {
    return <GlyphFrames className={cn(GLYPH_SIZES[props.size], tone)} />
  }
  return (
    <Loader2
      aria-hidden="true"
      className={cn("shrink-0 motion-safe:animate-spin", RING_SIZES[props.size], tone)}
    />
  )
}

function GlyphFrames({ className }: { className: string }) {
  const reduceMotion = usePrefersReducedMotion()
  const [i, setI] = useState(0)
  useEffect(() => {
    if (reduceMotion) return
    const t = setInterval(
      () => setI((n) => (n + 1) % SPINNER_FRAMES.length),
      SPINNER_FRAME_MS,
    )
    return () => clearInterval(t)
  }, [reduceMotion])
  return (
    <span aria-hidden="true" className={cn(GLYPH_SPINNER_CLASS, className)}>
      {SPINNER_FRAMES[reduceMotion ? 0 : i]}
    </span>
  )
}

// Muted inline spinner paired with loading text; callers own outer spacing.
// Set `announce` to mark the text `role="status"` when it appears unsolicited.
export function LoadingSentence({
  spinner,
  size,
  announce = false,
  children,
}: {
  spinner: SpinnerProps["kind"]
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
      {spinner === "glyph" ? (
        <Spinner kind="glyph" size="text" />
      ) : (
        <Spinner kind="ring" size={size === "sm" ? "md" : "sm"} />
      )}
      <span role={announce ? "status" : undefined}>{children}</span>
    </span>
  )
}
