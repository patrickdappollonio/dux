import { useEffect, useRef, useState, type ReactNode, type RefObject } from "react"
import { Check, CircleAlert } from "lucide-react"

import { Spinner } from "@/components/Spinner"
import { cn } from "@/lib/utils"

// A one-sentence status in a pill: quiet for a check that is running or found
// nothing to worry about, warning for what the person should know before going on.
export type StatusPillTone = "pending" | "quiet" | "warning"

const LOOK: Record<StatusPillTone, { frame: string; icon: ReactNode }> = {
  pending: {
    frame: "border-border/60 bg-muted/40 text-muted-foreground",
    icon: (
      <span className="mt-px flex">
        <Spinner kind="ring" size="sm" />
      </span>
    ),
  },
  quiet: {
    frame: "border-border/60 bg-muted/40 text-muted-foreground",
    icon: <Check className="mt-px size-3.5 shrink-0" />,
  },
  warning: {
    frame: "border-dux-warning/30 bg-dux-warning/10",
    icon: <CircleAlert className="mt-px size-3.5 shrink-0 text-dux-warning" />,
  },
}

function useWrapped(el: RefObject<HTMLElement | null>): boolean {
  const [wrapped, setWrapped] = useState(false)
  useEffect(() => {
    const node = el.current
    if (!node || typeof ResizeObserver === "undefined") return
    const observer = new ResizeObserver((entries) => {
      const box = entries[entries.length - 1]?.borderBoxSize?.[0]
      const height = box ? box.blockSize : node.getBoundingClientRect().height
      const line = parseFloat(getComputedStyle(node).lineHeight)
      setWrapped(Number.isFinite(line) && height > line * 1.5)
    })
    observer.observe(node)
    return () => observer.disconnect()
  }, [el])
  return wrapped
}

// Fully rounded while the sentence fits one line; a sentence that wraps, or one
// the caller says is long (`boxed`), gets the box corners instead.
export function StatusPill({
  tone,
  boxed = false,
  children,
}: {
  tone: StatusPillTone
  boxed?: boolean
  children: ReactNode
}) {
  const text = useRef<HTMLSpanElement>(null)
  const wrapped = useWrapped(text)
  return (
    <div
      role="status"
      className={cn(
        "flex items-start gap-1.5 self-start border px-2.5 py-[5px] text-xs",
        boxed || wrapped ? "rounded-lg" : "rounded-full",
        LOOK[tone].frame,
      )}
    >
      {LOOK[tone].icon}
      <span ref={text} className="min-w-0">
        {children}
      </span>
    </div>
  )
}
