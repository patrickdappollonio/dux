import type * as React from "react"

import {
  Tooltip,
  TooltipContent,
  TooltipProvider,
  TooltipTrigger,
} from "@/components/ui/tooltip"

// Tooltip wrapper replacing native `title=` attributes; renders `children` bare
// when `content` is empty or nullish instead of showing an empty popup.
export function SimpleTooltip({
  content,
  children,
  side = "top",
  anchor,
  delay = 300,
  open,
  onOpenChange,
  openOnHover = true,
}: {
  content: React.ReactNode
  children: React.ReactElement
  side?: React.ComponentProps<typeof TooltipContent>["side"]
  delay?: number
  /** What the popup is placed against, when that is not the trigger. */
  anchor?: React.ComponentProps<typeof TooltipContent>["anchor"]
  /** Controlled open state when a caller vetoes or forces the popup. */
  open?: boolean
  onOpenChange?: (open: boolean) => void
  /** When false, opens on keyboard focus only and ignores mouse hover. */
  openOnHover?: boolean
}) {
  if (content === null || content === undefined || content === "") {
    return children
  }
  return (
    <TooltipProvider delay={delay}>
      <Tooltip
        open={open}
        onOpenChange={(next, details) => {
          if (next && !openOnHover && details.reason === "trigger-hover") {
            details.cancel()
            return
          }
          onOpenChange?.(next)
        }}
      >
        <TooltipTrigger render={children} />
        <TooltipContent side={side} anchor={anchor}>{content}</TooltipContent>
      </Tooltip>
    </TooltipProvider>
  )
}
