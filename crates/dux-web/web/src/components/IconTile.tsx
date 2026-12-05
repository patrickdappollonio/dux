import type { ReactNode } from "react"

import { cn } from "@/lib/utils"

const SIZES = {
  sm: "size-6 rounded-md text-xs font-medium [&_svg]:size-3.5",
  md: "size-9 rounded-lg [&_svg]:size-[18px]",
  lg: "size-10 rounded-lg [&_svg]:size-5",
} as const

export type IconTileSize = keyof typeof SIZES

/** Decorative icon square (`aria-hidden`); pair with visible adjacent text.
 * Use `"action"` inside pressable controls and `"display"` for read-only tiles. */
export function IconTile({
  size,
  use,
  children,
}: {
  size: IconTileSize
  use: "action" | "display"
  children: ReactNode
}) {
  return (
    <span
      aria-hidden="true"
      data-use={use}
      className={cn(
        "flex shrink-0 items-center justify-center bg-muted",
        SIZES[size],
        use === "action"
          ? "border border-border/60 text-foreground/90"
          : "text-foreground",
      )}
    >
      {children}
    </span>
  )
}
