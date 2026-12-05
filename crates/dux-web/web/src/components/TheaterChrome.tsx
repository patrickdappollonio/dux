import { useLayoutEffect, useRef, useState, type ReactNode } from "react"

import { usePrefersReducedMotion } from "@/hooks/use-reduced-motion"
import { theaterTransitionMs } from "@/lib/theater"
import { cn } from "@/lib/utils"

// Collapses chrome to zero height and unmounts children once hidden so focus
// and screen readers cannot reach them; `useTheaterGesture` owns the PTY refit.
export function TheaterChrome({
  hidden,
  children,
}: {
  hidden: boolean
  children: ReactNode
}) {
  const reducedMotion = usePrefersReducedMotion()
  const ms = theaterTransitionMs(reducedMotion)
  const ref = useRef<HTMLDivElement | null>(null)
  const [mounted, setMounted] = useState(!hidden)

  // Synced during render so showing mounts children before the layout effect
  // measures them, and reduced motion cuts without a second paint.
  if (!hidden && !mounted) setMounted(true)
  if (hidden && mounted && ms === 0) setMounted(false)

  useLayoutEffect(() => {
    if (!hidden || ms === 0) return
    const timer = setTimeout(() => setMounted(false), ms)
    return () => clearTimeout(timer)
  }, [hidden, ms])

  useLayoutEffect(() => {
    const el = ref.current
    if (!el) return
    if (!mounted) {
      el.style.height = "0px"
      return
    }
    const natural = el.scrollHeight
    if (hidden) {
      el.style.height = `${natural}px`
      // Force the browser to take the explicit height before the zero lands,
      // or the two writes coalesce into one and there is nothing to animate.
      void el.offsetHeight
      el.style.height = "0px"
      return
    }
    el.style.height = `${natural}px`
    const timer = setTimeout(() => {
      if (ref.current) ref.current.style.height = ""
    }, ms)
    return () => clearTimeout(timer)
  }, [hidden, mounted, ms])

  return (
    <div
      ref={ref}
      data-testid="theater-chrome"
      data-hidden={hidden ? "true" : "false"}
      className={cn(
        "relative z-10 shrink-0 overflow-hidden",
        // Literal `duration-300` for Tailwind scanning (matches `THEATER_TRANSITION_MS`);
        // `translate` (not `transform`) matches Tailwind's `-translate-y-*` property.
        "motion-safe:transition-[height,opacity,translate] motion-safe:duration-300 motion-safe:ease-[cubic-bezier(0.2,0,0,1)]",
        hidden && "-translate-y-3.5 opacity-0",
      )}
    >
      {mounted ? children : null}
    </div>
  )
}
