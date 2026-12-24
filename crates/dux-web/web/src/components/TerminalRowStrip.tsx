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
  openForceStopClosing,
  reorderTerminalRow,
  selectTerminal,
  terminalActiveElsewhere,
  useDux,
} from "@/lib/store"
import type { TerminalOwnerRef } from "@/lib/terminalOwner"
import { terminalTitle } from "@/lib/terminals"
import { ClosingTabPill } from "@/components/ClosingTabPill"
import { drawnRowTabs } from "@/lib/closing"
import type { ClosingTerminalView, TerminalView } from "@/lib/types"

// Tab strip for a terminal row; while this device does not drive it, only picking a tab stays enabled.
export function TerminalRowStrip({
  rowId,
  owner,
  tabs,
  closing = [],
  activeTerminal,
  maxTabs,
  unlisted = null,
}: {
  rowId: string
  owner: TerminalOwnerRef
  tabs: TerminalView[]
  /** The row's tabs a person closed whose shell has not exited yet, drawn in
   * the places they were closed from. */
  closing?: readonly ClosingTerminalView[]
  activeTerminal: string
  maxTabs?: number
  /** A tab just added that the workspace does not list yet, last in `tabs`. */
  unlisted?: string | null
}) {
  const state = useDux()
  const ids = tabs.map((t) => t.id)
  const drawn = drawnRowTabs(tabs, closing)
  const attachStrip = useKeepCueClocks(drawn.map((d) => d.item.id).join("\n"))
  const rowAnswer = useRowWatch(rowKeyOfTerminalRow(rowId)).block
  const block = agentChangeBlock(rowAnswer, () => terminalActiveElsewhere(state, activeTerminal))
  const device = useRowDriverLabel({ terminalId: activeTerminal })
  const cap = maxTabs ?? DEFAULT_AGENT_TABS_MAX
  const atCap = tabs.length >= cap
  const adding = state.addRowTabInFlight.includes(rowId)
  // dux refuses a tab in a row whose every tab is closing.
  const rowClosing = tabs.length === 0 && closing.length > 0
  const hint = rowClosing
    ? "This terminal is closing, so no tab can be added to it"
    : block !== null
      ? addToTerminalRowBlockHint(block, device)
      : atCap
        ? tabLimitHint(cap)
        : adding
          ? ADDING_TAB_HINT
          : "New terminal tab"
  const disabled = rowClosing || block !== null || atCap || adding
  const changeReason = block === null ? null : changeBlockReason(block, "terminal", device)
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
            loading={adding}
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
        {drawn.map(({ kind, item }) =>
          kind === "closing" ? (
            <ClosingTabPill
              key={item.id}
              id={item.id}
              label={item.label}
              active={item.id === activeTerminal}
              onSelect={() => selectTerminal(item.id, owner)}
              menuLabel="Terminal actions"
              changeReason={changeReason}
              onForceStop={() => openForceStopClosing({ kind: "terminal", terminalId: item.id })}
            />
          ) : (
            <TerminalTabPill
              key={item.id}
              terminal={item}
              label={terminalTitle(item, tabs)}
              active={item.id === activeTerminal}
              onSelect={() => selectTerminal(item.id, owner)}
              onClose={() => openDeleteTerminal(item.id)}
              changeReason={changeReason}
              withMenu={item.id !== unlisted}
              closeOnMiddleClick
            />
          ),
        )}
      </SortableStrip>
    </TabStrip>
  )
}
