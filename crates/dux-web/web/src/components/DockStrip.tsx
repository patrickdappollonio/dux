import { Plus } from "lucide-react"

import { ExplainedWhenDisabled } from "@/components/ExplainedWhenDisabled"
import { SimpleTooltip } from "@/components/SimpleTooltip"
import { SortableStrip } from "@/components/SortableStrip"
import {
  TAB_STRIP_BUTTON_DISABLED_TAP_AREA,
  TabStrip,
  TabStripButton,
} from "@/components/TabStrip"
import { TerminalTabPill } from "@/components/TerminalTabPill"
import {
  addToAgentBlockHint,
  agentChangeBlockReason,
  useRowDriverLabel,
  useAgentChangeBlockById,
} from "@/hooks/use-agent-active-elsewhere"
import { useKeepCueClocks } from "@/hooks/use-keep-cue-clocks"
import { usePendingPress } from "@/hooks/use-pending-press"
import { ADDING_TAB_HINT } from "@/lib/agentTabs"
import type { ComputerLayout, LayoutAction } from "@/lib/layoutModel"
import { layoutControls } from "@/components/stackLayoutControls"
import {
  createTerminal,
  openDeleteTerminal,
  reorderDock,
  selectTerminal,
} from "@/lib/store"
import type { RowBlock } from "@/lib/paneCover"
import { terminalTitle } from "@/lib/terminals"
import type { TerminalView } from "@/lib/types"

// An agent's sortable terminal dock strip with per-terminal actions and desktop layout controls.
export function DockStrip({
  sessionId,
  terminals,
  activeTerminal,
  layout,
  onLayoutAction,
  unlisted = null,
}: {
  sessionId: string
  terminals: TerminalView[]
  activeTerminal: string | null
  /** A terminal just created that the workspace does not list yet: its pill
   * has no menu until it does, because its close confirm has nothing to show. */
  unlisted?: string | null
  /** Absent on a phone, which has no layout to change. */
  layout?: ComputerLayout
  onLayoutAction?: (action: LayoutAction) => void
}) {
  const ids = terminals.map((t) => t.id)
  const attachStrip = useKeepCueClocks(ids.join("\n"))
  const block = useAgentChangeBlockById(sessionId)
  const device = useRowDriverLabel({ sessionId })
  return (
    <TabStrip
      label="Terminals"
      besidePaneDivider
      stripRef={attachStrip}
      data-testid="dock-strip"
      trailing={
        <DockControls
          sessionId={sessionId}
          block={block}
          device={device}
          layout={layout}
          onLayoutAction={onLayoutAction}
        />
      }
    >
      <SortableStrip
        ids={ids}
        onReorder={(next) => reorderDock(sessionId, next)}
        disabled={block !== null}
      >
        {terminals.map((terminal) => (
          <TerminalTabPill
            key={terminal.id}
            terminal={terminal}
            label={terminalTitle(terminal, terminals)}
            active={terminal.id === activeTerminal}
            onSelect={() => selectTerminal(terminal.id, { kind: "session", sessionId })}
            onClose={() => openDeleteTerminal(terminal.id)}
            changeReason={block === null ? null : agentChangeBlockReason(block, device)}
            withMenu={terminal.id !== unlisted}
          />
        ))}
      </SortableStrip>
    </TabStrip>
  )
}

function DockControls({
  sessionId,
  block,
  device,
  layout,
  onLayoutAction,
}: {
  sessionId: string
  block: RowBlock | null
  device: string | null
  layout?: ComputerLayout
  onLayoutAction?: (action: LayoutAction) => void
}) {
  const { pending, press } = usePendingPress(sessionId)
  return (
    <>
      <ExplainedWhenDisabled
        disabled={block !== null || pending}
        hint={
          block !== null
            ? addToAgentBlockHint(block, device)
            : pending
              ? ADDING_TAB_HINT
              : "New terminal tab"
        }
        // 2px more on a tablet keeps the +'s tap area off the last pill's ⋯,
        // whose own reaches 1px past its pill.
        className="md:pointer-coarse:ml-0.5"
        disabledClassName={TAB_STRIP_BUTTON_DISABLED_TAP_AREA}
      >
        <TabStripButton
          aria-label="New terminal tab"
          disabled={block !== null}
          loading={pending}
          onClick={() => press(() => createTerminal(sessionId))}
        >
          <Plus className="size-4" />
        </TabStripButton>
      </ExplainedWhenDisabled>
      {/* Pushed to the far end away from +; 16px tablet gap keeps layout
          controls' 40px tap areas from overlapping. */}
      {layout !== undefined && onLayoutAction !== undefined ? (
        <div className="ml-auto flex shrink-0 items-center gap-0.5 pl-2 md:pointer-coarse:gap-4">
          {layoutControls(layout).map((control) => (
            <SimpleTooltip key={control.action} content={control.label}>
              <TabStripButton
                aria-label={control.label}
                onClick={() => onLayoutAction(control.action)}
              >
                <control.icon className="size-3.5" />
              </TabStripButton>
            </SimpleTooltip>
          ))}
        </div>
      ) : null}
    </>
  )
}
