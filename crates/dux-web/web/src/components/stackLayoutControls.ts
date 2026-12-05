import { ChevronDown, ChevronUp, Maximize2, Minimize2 } from "lucide-react"
import type { LucideIcon } from "lucide-react"

import type { ComputerLayout, LayoutAction } from "@/lib/layoutModel"

export interface LayoutControl {
  action: LayoutAction
  icon: LucideIcon
  label: string
}

export function layoutControls(layout: ComputerLayout): LayoutControl[] {
  switch (layout) {
    case "split":
      return [
        { action: "hideTerminals", icon: ChevronDown, label: "Hide terminals" },
        { action: "maximizeTerminal", icon: Maximize2, label: "Maximize terminal" },
      ]
    case "agent":
      return [{ action: "restore", icon: ChevronUp, label: "Show terminals" }]
    case "terminal":
      return [{ action: "restore", icon: Minimize2, label: "Restore the split" }]
  }
}
