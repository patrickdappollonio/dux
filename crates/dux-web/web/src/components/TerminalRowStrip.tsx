import { Plus } from "lucide-react"

import { ExplainedWhenDisabled } from "@/components/ExplainedWhenDisabled"
import { SortableStrip } from "@/components/SortableStrip"
import {
  TAB_STRIP_BUTTON_DISABLED_TAP_AREA,
  TabStrip,
  TabStripButton,
} from "@/components/TabStrip"
import { TerminalTabPill } from "@/components/TerminalTabPill"
import {
  addToTerminalRowBlockHint,
  agentChangeBlock,
  changeBlockReason,
  useRowDriverLabel,
} from "@/hooks/use-agent-active-elsewhere"
import { useKeepCueClocks } from "@/hooks/use-keep-cue-clocks"
import { ADDING_TAB_HINT, tabLimitHint } from "@/lib/agentTabs"
import { DEFAULT_AGENT_TABS_MAX } from "@/lib/bootstrapApi"
import { rowKeyOfTerminalRow, useRowWatch } from "@/lib/paneCover"
import {
  addTerminalRowTab,
  openDeleteTerminal,
  reorderTerminalRow,
  selectTerminal,
  terminalActiveElsewhere,
  useDux,
} from "@/lib/store"
import type { TerminalOwnerRef } from "@/lib/terminalOwner"
import { terminalTitle } from "@/lib/terminals"
import type { TerminalView } from "@/lib/types"

// A terminal row's strip, drawn with the pills of an agent's terminal dock. While
// this device does not drive the row, everything but picking a tab is off.
export function TerminalRowStrip({
  rowId,
  owner,
  tabs,
  activeTerminal,
  maxTabs,
  unlisted = null,
}: {
  rowId: string
  owner: TerminalOwnerRef
  tabs: TerminalView[]
  activeTerminal: string
  maxTabs?: number
  /** A tab just added that the workspace does not list yet, last in `tabs`. */
  unlisted?: string | null
}) {
  const state = useDux()
  const ids = tabs.map((t) => t.id)
  const attachStrip = useKeepCueClocks(ids.join("\n"))
  const rowAnswer = useRowWatch(rowKeyOfTerminalRow(rowId)).block
  const block = agentChangeBlock(rowAnswer, () => terminalActiveElsewhere(state, activeTerminal))
  const device = useRowDriverLabel({ terminalId: activeTerminal })
  const cap = maxTabs ?? DEFAULT_AGENT_TABS_MAX
  const atCap = tabs.length >= cap
  const adding = state.addRowTabInFlight.includes(rowId)
  const hint =
    block !== null
      ? addToTerminalRowBlockHint(block, device)
      : atCap
        ? tabLimitHint(cap)
        : adding
          ? ADDING_TAB_HINT
          : "New terminal tab"
  const disabled = block !== null || atCap || adding
  return (
    <TabStrip
      label="Terminals"
      besidePaneDivider={false}
      stripRef={attachStrip}
      data-testid="terminal-row-strip"
      trailing={
        <ExplainedWhenDisabled
          disabled={disabled}
          hint={hint}
          // 2px more on a tablet keeps the +'s tap area off the last pill's ⋯,
          // whose own reaches 1px past its pill.
          className="md:pointer-coarse:ml-0.5"
          disabledClassName={TAB_STRIP_BUTTON_DISABLED_TAP_AREA}
        >
          <TabStripButton
            aria-label="New terminal tab"
            disabled={disabled}
            onClick={() => addTerminalRowTab(rowId, owner)}
          >
            <Plus className="size-4" />
          </TabStripButton>
        </ExplainedWhenDisabled>
      }
    >
      <SortableStrip
        ids={ids}
        onReorder={(next) => reorderTerminalRow(rowId, next)}
        disabled={block !== null}
      >
        {tabs.map((terminal) => (
          <TerminalTabPill
            key={terminal.id}
            terminal={terminal}
            label={terminalTitle(terminal, tabs)}
            active={terminal.id === activeTerminal}
            onSelect={() => selectTerminal(terminal.id, owner)}
            onClose={() => openDeleteTerminal(terminal.id)}
            changeReason={block === null ? null : changeBlockReason(block, "terminal", device)}
            withMenu={terminal.id !== unlisted}
            closeOnMiddleClick
          />
        ))}
      </SortableStrip>
    </TabStrip>
  )
}
