import { Circle } from "lucide-react"

import { layoutControls } from "@/components/stackLayoutControls"
import { SimpleTooltip } from "@/components/SimpleTooltip"
import { WorkingGlyph } from "@/components/WorkingGlyph"
import { IconButtonGroup, type IconAction } from "@/components/ui/icon-button-group"
import { ATTENTION_LOOK, FAILED_LOOK } from "@/lib/agentRow"
import type { ComputerLayout, LayoutAction } from "@/lib/layoutModel"
import type { SessionView } from "@/lib/types"

/** Where the control rests on the stack's box. */
export type LayoutControlPlacement =
  /** Centred on the divider, whose top edge sits this far down the stack. */
  | { kind: "divider"; agentPercent: number }
  /** Tucked inside the bottom of the stack, over a divider folded to it. */
  | { kind: "bottom" }
  /** Tucked under a divider folded to the top, below the agent's strip or band. */
  | { kind: "top"; belowPx: number }

// Floating layout control over an agent stack's divider: the layout's actions
// as one icon group, with the agent's state dot beside it while the terminal is
// maximized and hides the agent pane.
export function StackLayoutControl({
  session,
  layout,
  placement,
  onLayoutAction,
}: {
  session: SessionView
  layout: ComputerLayout
  placement: LayoutControlPlacement
  onLayoutAction: (action: LayoutAction) => void
}) {
  const [first, ...rest] = layoutControls(layout).map(
    (control): IconAction => ({
      label: control.label,
      icon: control.icon,
      onClick: () => onLayoutAction(control.action),
    }),
  )
  return (
    <div
      data-testid="stack-layout-control"
      className="absolute right-3 z-30 flex items-center gap-1.5"
      style={placementStyle(placement)}
    >
      {layout === "terminal" ? <AgentStateDot session={session} /> : null}
      <IconButtonGroup actions={[first, ...rest]} overContent />
    </div>
  )
}

function placementStyle(placement: LayoutControlPlacement): React.CSSProperties {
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

// Non-bouncing agent activity dot shown beside the control while the terminal
// is maximized, on an opaque disc so it reads over the terminal's text.
function AgentStateDot({ session }: { session: SessionView }) {
  const attention = session.needs_attention
  const failed = !attention && session.turn_failed_unseen === true
  const working =
    !attention && !failed && session.status === "active" && session.working && !session.typing
  if (!attention && !failed && !working) return null
  const label = attention ? "Needs attention" : failed ? "Failed" : "The agent is working"
  return (
    <span className="dux-over-content-surface flex size-4 items-center justify-center rounded-full border shadow-lg">
      <SimpleTooltip content={label}>
        <span role="img" aria-label={label} className="inline-flex">
          <WorkingGlyph
            icon={Circle}
            working={working}
            look={
              attention
                ? ATTENTION_LOOK
                : failed
                  ? FAILED_LOOK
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
