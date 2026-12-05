"use client"

import * as ResizablePrimitive from "react-resizable-panels"

import { DIVIDER_CHROME, DIVIDER_TARGET_MIN } from "@/lib/paneDivider"
import { useDividerHeld } from "@/hooks/use-divider-drag"
import { cn } from "@/lib/utils"

function ResizablePanelGroup({
  className,
  ...props
}: ResizablePrimitive.GroupProps) {
  return (
    <ResizablePrimitive.Group
      data-slot="resizable-panel-group"
      resizeTargetMinimumSize={DIVIDER_TARGET_MIN}
      className={cn(
        "flex h-full w-full aria-[orientation=vertical]:flex-col",
        className
      )}
      {...props}
    />
  )
}

function ResizablePanel({ ...props }: ResizablePrimitive.PanelProps) {
  return <ResizablePrimitive.Panel data-slot="resizable-panel" {...props} />
}

function ResizableHandle({
  className,
  children,
  ...props
}: ResizablePrimitive.SeparatorProps) {
  // react-resizable-panels leaves data-separator stuck after a cancelled touch;
  // useDividerHeld tracks data-dux-held cleanly across all gesture endings.
  const heldRef = useDividerHeld()
  return (
    <ResizablePrimitive.Separator
      elementRef={heldRef}
      data-slot="resizable-handle"
      className={cn(
        "relative flex w-px items-center justify-center bg-border ring-offset-background",
        DIVIDER_CHROME,
        "aria-[orientation=horizontal]:h-px aria-[orientation=horizontal]:w-full aria-[orientation=horizontal]:cursor-row-resize aria-[orientation=horizontal]:after:left-0 aria-[orientation=horizontal]:after:h-1 aria-[orientation=horizontal]:after:w-full aria-[orientation=horizontal]:after:translate-x-0 aria-[orientation=horizontal]:after:-translate-y-1/2",
        className
      )}
      {...props}
    >
      {children}
    </ResizablePrimitive.Separator>
  )
}

export { ResizableHandle, ResizablePanel, ResizablePanelGroup }
