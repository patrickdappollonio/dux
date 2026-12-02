import { Plus, SquareTerminal, X } from "lucide-react"

import { ExplainedWhenDisabled } from "@/components/ExplainedWhenDisabled"
import { MenuReasonsHead } from "@/components/MenuReason"
import { SortableStrip } from "@/components/SortableStrip"
import {
  TAB_STRIP_BUTTON_DISABLED_TAP_AREA,
  TabPill,
  TabStrip,
  TabStripButton,
} from "@/components/TabStrip"
import { WorkingGlyph } from "@/components/WorkingGlyph"
import { DropdownMenuContent, DropdownMenuItem } from "@/components/ui/dropdown-menu"
import {
  addToTerminalRowBlockHint,
  agentChangeBlock,
  changeBlockReason,
  useRowDriverLabel,
} from "@/hooks/use-agent-active-elsewhere"
import { useKeepCueClocks } from "@/hooks/use-keep-cue-clocks"
import { useMenuReason } from "@/hooks/use-menu-reason"
import { usePillSort } from "@/hooks/use-pill-sort"
import { ADDING_TAB_HINT, tabLimitHint } from "@/lib/agentTabs"
import { DEFAULT_AGENT_TABS_MAX } from "@/lib/bootstrapApi"
import { rowKeyOfTerminalRow, useRowWatch, type RowBlock } from "@/lib/paneCover"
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
}: {
  rowId: string
  owner: TerminalOwnerRef
  tabs: TerminalView[]
  activeTerminal: string
  maxTabs?: number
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
          <RowTabPill
            key={terminal.id}
            terminal={terminal}
            owner={owner}
            label={terminalTitle(terminal, tabs)}
            active={terminal.id === activeTerminal}
            block={block}
            device={device}
          />
        ))}
      </SortableStrip>
    </TabStrip>
  )
}

function RowTabPill({
  terminal,
  owner,
  label,
  active,
  block,
  device,
}: {
  terminal: TerminalView
  owner: TerminalOwnerRef
  label: string
  active: boolean
  /** Why nothing here may change the row, or null when it may. */
  block: RowBlock | null
  device: string | null
}) {
  const sort = usePillSort(terminal.id)
  const changeReason = useMenuReason(
    block === null ? null : changeBlockReason(block, "terminal", device),
  )
  return (
    <TabPill
      data-cue-key={terminal.id}
      active={active}
      sort={sort}
      onSelect={() => selectTerminal(terminal.id, owner)}
      // The press is cancelled so the browser starts no autoscroll or paste; the
      // target check keeps a middle click in the ⋯ menu's portal out of it.
      onMouseDown={(e) => {
        if (e.button === 1) e.preventDefault()
      }}
      onAuxClick={(e) => {
        if (e.button !== 1 || !e.currentTarget.contains(e.target as Node)) return
        if (block !== null) return
        openDeleteTerminal(terminal.id)
      }}
      // The dock strip's glyph: typing stands the cue down, and a terminal never
      // needs you.
      icon={
        <WorkingGlyph
          icon={SquareTerminal}
          working={terminal.working && !terminal.typing}
          className="size-3.5"
        />
      }
      label={label}
      menu={{
        label: "Terminal actions",
        content: (
          <DropdownMenuContent align="start" onClick={(e) => e.stopPropagation()}>
            {/* Neutral, like every destructive item; the confirm is the danger
                signal. */}
            <MenuReasonsHead reasons={[changeReason]} />
            <DropdownMenuItem
              disabled={block !== null}
              aria-describedby={changeReason.describedBy}
              onClick={() => openDeleteTerminal(terminal.id)}
            >
              <X />
              Close terminal…
            </DropdownMenuItem>
          </DropdownMenuContent>
        ),
      }}
    />
  )
}
