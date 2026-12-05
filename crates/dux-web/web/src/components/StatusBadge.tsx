import { Circle, CirclePause } from "lucide-react"

import { Badge } from "@/components/ui/badge"
import {
  Tooltip,
  TooltipContent,
  TooltipProvider,
  TooltipTrigger,
} from "@/components/ui/tooltip"
import type { SessionStatus } from "@/lib/types"
import { cn } from "@/lib/utils"

// `bg-transparent` overrides `Badge`'s default `bg-primary` fill so only the
// icon and label carry status color.
const STATUS: Record<
  SessionStatus,
  { className: string; Icon: typeof Circle; fill: boolean; label: string }
> = {
  active: {
    className: "border-transparent bg-transparent text-dux-active",
    Icon: Circle,
    fill: true,
    label: "active",
  },
  detached: {
    className: "border-transparent bg-transparent text-dux-detached",
    Icon: CirclePause,
    fill: false,
    label: "detached",
  },
  exited: {
    className: "border-transparent bg-transparent text-muted-foreground",
    Icon: Circle,
    fill: false,
    label: "exited",
  },
}

export function StatusBadge({
  status,
  iconOnly = false,
  working = false,
}: {
  status: SessionStatus
  // Show only the colored icon, with the label in a hover tooltip.
  iconOnly?: boolean
  // Appends ", working" and pulses the dot; honored for "active" status only.
  working?: boolean
}) {
  const s = STATUS[status]
  const streaming = status === "active" && working
  const label = streaming ? `${s.label}, working` : s.label

  const dotClass = cn(
    "size-2.5 agent-status-dot",
    s.fill && "fill-current",
    streaming && "agent-status-dot--on",
  )

  const dot = <s.Icon className={dotClass} />

  if (iconOnly) {
    return (
      <TooltipProvider delay={300}>
        <Tooltip>
          <TooltipTrigger
            render={
              // `role="img"` so the aria-label is announced: a bare span's is
              // ignored by most screen readers, and the dot is visual only.
              <Badge
                role="img"
                className={`${s.className} px-1.5`}
                aria-label={label}
              />
            }
          >
            {dot}
          </TooltipTrigger>
          <TooltipContent side="right">{label}</TooltipContent>
        </Tooltip>
      </TooltipProvider>
    )
  }

  return (
    <Badge className={s.className}>
      <s.Icon data-icon="inline-start" className={dotClass} />
      {label}
    </Badge>
  )
}
