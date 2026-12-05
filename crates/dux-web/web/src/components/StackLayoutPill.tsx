import { Circle } from "lucide-react"

import { layoutControls } from "@/components/stackLayoutControls"
import { SimpleTooltip } from "@/components/SimpleTooltip"
import { WorkingGlyph } from "@/components/WorkingGlyph"
import { Button } from "@/components/ui/button"
import type { ComputerLayout, LayoutAction } from "@/lib/layoutModel"
import type { SessionView } from "@/lib/types"

/** Where the pill rests on the stack's box. */
export type LayoutPillPlacement =
  /** Centred on the divider, whose top edge sits this far down the stack. */
  | { kind: "divider"; agentPercent: number }
  /** Tucked inside the bottom of the stack, over a divider folded to it. */
  | { kind: "bottom" }
  /** Tucked under a divider folded to the top, below the agent's strip or band. */
  | { kind: "top"; belowPx: number }

const PILL_BUTTON = "size-8 shrink-0 rounded-full pointer-coarse:size-10"

// Floating layout-control pill over an agent stack's divider; includes an
// agent state dot when the terminal is maximized and hides the agent pane.
export function StackLayoutPill({
  session,
  layout,
  placement,
  onLayoutAction,
}: {
  session: SessionView
  layout: ComputerLayout
  placement: LayoutPillPlacement
  onLayoutAction: (action: LayoutAction) => void
}) {
  return (
    <div
      data-testid="stack-layout-pill"
      className="dux-pill-surface absolute right-3 z-30 flex items-center gap-0.5 rounded-full border p-1 shadow-lg"
      style={placementStyle(placement)}
    >
      {layout === "terminal" ? <AgentStateDot session={session} /> : null}
      {layoutControls(layout).map((control) => (
        <SimpleTooltip key={control.action} content={control.label}>
          <Button
            variant="ghost"
            size="icon"
            aria-label={control.label}
            className={PILL_BUTTON}
            onClick={() => onLayoutAction(control.action)}
          >
            <control.icon />
          </Button>
        </SimpleTooltip>
      ))}
    </div>
  )
}

function placementStyle(placement: LayoutPillPlacement): React.CSSProperties {
  switch (placement.kind) {
    case "divider":
      // The divider is 1px, so its middle is half a pixel below where it starts.
      return { top: `calc(${placement.agentPercent}% + 0.5px)`, transform: "translateY(-50%)" }
    case "bottom":
      return { bottom: "12px" }
    case "top":
      return { top: `${placement.belowPx + 12}px` }
  }
}

// Non-bouncing agent activity dot shown in the pill while the terminal is maximized.
export function AgentStateDot({ session }: { session: SessionView }) {
  const attention = session.needs_attention
  const working = !attention && session.status === "active" && session.working && !session.typing
  if (!attention && !working) return null
  const label = attention ? "Needs attention" : "The agent is working"
  return (
    <span className="flex size-8 items-center justify-center pointer-coarse:size-10">
      <SimpleTooltip content={label}>
        <span role="img" aria-label={label} className="inline-flex">
          <WorkingGlyph
            icon={Circle}
            working={working}
            look={
              attention
                ? "text-cyan-100 motion-safe:animate-attention-pulse motion-reduce:animate-none"
                : "text-dux-working"
            }
            bounce={false}
            cueKey={`layout-dot:${session.id}`}
            className="size-2 fill-current stroke-none"
          />
        </span>
      </SimpleTooltip>
    </span>
  )
}
