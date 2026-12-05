import { ResizableHandle } from "@/components/ui/resizable"

// Uses an unpainted ::after grab band instead of a taller handle so page
// background does not show as a gap between the two terminals.
export function DockDivider({ disabled }: { disabled: boolean }) {
  return (
    <ResizableHandle
      disabled={disabled}
      // Inset 1px so the horizontal line does not paint over the sidebar border
      // pinned in the center pane's first column.
      className="group/divider ml-px aria-[orientation=horizontal]:w-[calc(100%-1px)] aria-[orientation=horizontal]:after:h-2.5 pointer-coarse:aria-[orientation=horizontal]:after:h-5"
    >
      <span
        aria-hidden
        data-testid="dock-divider-grip"
        className="pointer-events-none absolute top-1/2 left-1/2 h-[5px] w-8 -translate-x-1/2 -translate-y-1/2 rounded-full bg-muted-foreground/50 group-hover/divider:bg-muted-foreground group-data-[dux-held=true]/divider:bg-muted-foreground"
      />
    </ResizableHandle>
  )
}
