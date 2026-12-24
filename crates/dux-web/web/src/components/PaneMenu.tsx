import { Check, Maximize2, Plus, Settings, SquareSlash, TextSelect } from "lucide-react"
import { useState, type ReactNode, type Ref } from "react"

import { EllipsisMenuTrigger } from "@/components/EllipsisMenuTrigger"
import { AppMenuBody } from "@/components/AppMenu"
import { AgentActionsMenu } from "@/components/AgentActionsMenu"
import { useFoldHold } from "@/hooks/use-fold-to-fit"
import { useAgentChangeReason } from "@/hooks/use-agent-change-reason"
import { InputMenuItems } from "@/components/InputMenuItems"
import { MenuItemReason } from "@/components/MenuReason"
import { useMenuReason } from "@/hooks/use-menu-reason"
import { PaneInputGroup } from "@/components/PaneInputGroup"
import { SimpleTooltip } from "@/components/SimpleTooltip"
import { TerminalActionsMenu } from "@/components/TerminalActionsMenu"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
} from "@/components/ui/dropdown-menu"
import { MENU_GROUP_LABELS } from "@/lib/menuGroupLabels"
import { useAgentRowWatch } from "@/lib/paneCover"
import { usePaneSelectMode, type PaneSelectMode } from "@/lib/paneSelectMode"
import { useDux } from "@/lib/store"
import { closingTerminalOf } from "@/lib/closing"
import { spineListsTerminal } from "@/lib/terminals"
import type { SelectedTarget, TerminalOwnerRef } from "@/lib/store"
import type { SessionView } from "@/lib/types"

// Accessible trigger names shared with sidebar rows so every anchor uses the
// same label.
export const PANE_MENU_AGENT_LABEL = "Session actions"
export const PANE_MENU_TERMINAL_LABEL = "Terminal actions"

function paneInputPtyIds(
  subject: PaneMenuSubject,
  pane: PaneMenuPane | undefined,
): string[] {
  if (pane) return [pane.kind === "agent" ? pane.tabId : pane.terminalId]
  if (subject.kind === "agent") {
    return [subject.session.id, ...subject.session.tabs.map((t) => t.id)]
  }
  return [subject.terminalId]
}

export type PaneMenuSubject =
  | { kind: "agent"; session: SessionView }
  | { kind: "terminal"; terminalId: string; owner: TerminalOwnerRef }

// Mounted pane under this anchor, separate from `subject` because a
// session-owned terminal registers under its own id while wearing the agent's menu.
export type PaneMenuPane = SelectedTarget

// Trigger style: `cluster` is the bare 40px circle on the flap/pill; `header`
// is the outline button shared with header controls.
export type PaneMenuAppearance = "cluster" | "header"

// Required with no default: include the "Settings" submenu only on anchors
// where the app-menu cog is not on screen.
export type PaneMenuSettingsDrill = {
  settingsDrill: boolean
}

// Header controls currently folded into the `⋯` menu; omitted controls remain in the header.
export type FoldedHeaderControls = {
  newTab?: () => void
  newTabBlocked?: string | null
  theater?: () => void
  macros?: () => void
  macrosBlocked?: string | null
}

function paneMenuLabel(subject: PaneMenuSubject): string {
  return subject.kind === "agent"
    ? PANE_MENU_AGENT_LABEL
    : PANE_MENU_TERMINAL_LABEL
}

// Shared `⋯` menu anchored on pane headers, the phone flap, and the theater
// pill; anchors vary only placement, trigger style, folded controls, and Settings drill.
export function PaneMenu({
  subject,
  pane,
  side = "bottom",
  appearance = "cluster",
  settingsDrill,
  folded,
  triggerRef,
  onCloseComplete,
}: {
  subject: PaneMenuSubject
  pane?: PaneMenuPane
  // Popover side on desktop; phones ignore this and render a bottom sheet.
  side?: "top" | "bottom"
  appearance?: PaneMenuAppearance
  folded?: FoldedHeaderControls
  triggerRef?: Ref<HTMLButtonElement>
  // Fires after close animation completes, for dialogs that wait for focus hand-back.
  onCloseComplete?: () => void
} & PaneMenuSettingsDrill) {
  const cluster = appearance === "cluster"
  const label = paneMenuLabel(subject)
  // Hold header folding while the menu is open so rows do not shift under focus.
  const [menuOpen, setMenuOpen] = useState(false)
  const settleFold = useFoldHold(menuOpen)
  return (
    <DropdownMenu
      onOpenChange={setMenuOpen}
      onOpenChangeComplete={(open) => {
        // Open any queued dialog before releasing the fold hold so the dialog
        // can claim the hold without a flicker in between.
        if (!open) onCloseComplete?.()
        if (!open) settleFold()
      }}
    >
      <SimpleTooltip content={label}>
        <EllipsisMenuTrigger
          ref={triggerRef}
          placement={cluster ? "floating" : "header"}
          aria-label={label}
        />
      </SimpleTooltip>
      <DropdownMenuContent align="end" side={side}>
        <PaneMenuBody
          subject={subject}
          pane={pane}
          settingsDrill={settingsDrill}
          folded={folded}
        />
      </DropdownMenuContent>
    </DropdownMenu>
  )
}

// Menu body shared by PaneMenu and sidebar row menus.
export function PaneMenuBody({
  subject,
  pane,
  settingsDrill,
  folded,
}: {
  subject: PaneMenuSubject
  pane?: PaneMenuPane
  folded?: FoldedHeaderControls
} & PaneMenuSettingsDrill) {
  const { theater, spine } = useDux()
  const ptyIds = paneInputPtyIds(subject, pane)
  const selectMode = usePaneSelectMode(ptyIds)
  // Under the agent's take-over card nothing names one of its terminals.
  const watched = useAgentRowWatch(
    subject.kind === "agent" ? subject.session.id : null,
  ).watched
  // Shared so the companion terminal group can reference the agent's disabled reason.
  const agentReason = useAgentChangeReason(subject.kind === "agent" ? subject.session : null)
  const actions: ReactNode =
    subject.kind === "agent" ? (
      <AgentActionsMenu session={subject.session} changeReason={agentReason} />
    ) : (
      <TerminalActionsMenu
        terminalId={subject.terminalId}
        owner={subject.owner}
      />
    )
  // Companion terminal actions under an agent menu; wait until the spine lists
  // the terminal, open or closing, so the group is not empty while editor
  // entries are omitted.
  const paneActions: ReactNode =
    subject.kind === "agent" &&
    pane?.kind === "terminal" &&
    !watched &&
    (spineListsTerminal(spine?.terminals, pane.terminalId) ||
      closingTerminalOf(spine, pane.terminalId) !== undefined) ? (
      <>
        <DropdownMenuSeparator />
        <TerminalActionsMenu
          terminalId={pane.terminalId}
          owner={pane.owner}
          // The agent's own group above already opens this same editor.
          editorEntries={false}
          reasonAbove={agentReason}
        />
      </>
    ) : null
  return (
    <>
      <PaneInputGroup ptyIds={ptyIds} />
      <PaneGroup controls={folded} theater={theater} selectMode={selectMode} />
      {actions}
      {paneActions}
      {theater ? (
        <>
          <DropdownMenuSeparator />
          <DropdownMenuGroup>
            <DropdownMenuLabel>{MENU_GROUP_LABELS.theater}</DropdownMenuLabel>
            <InputMenuItems theaterExit />
          </DropdownMenuGroup>
        </>
      ) : null}
      {settingsDrill ? (
        <>
          <DropdownMenuSeparator />
          <DropdownMenuGroup>
            <DropdownMenuLabel>{MENU_GROUP_LABELS.app}</DropdownMenuLabel>
            <DropdownMenuSub>
              <DropdownMenuSubTrigger>
                <Settings />
                Settings
              </DropdownMenuSubTrigger>
              <DropdownMenuSubContent side="left">
                <AppMenuBody />
              </DropdownMenuSubContent>
            </DropdownMenuSub>
          </DropdownMenuGroup>
        </>
      ) : null}
    </>
  )
}

// The pane's own group: the header controls folded into the menu, and the
// touch select-text mode of the terminal the pane shows.
function PaneGroup({
  controls = {},
  theater,
  selectMode,
}: {
  controls?: FoldedHeaderControls
  theater: boolean
  selectMode: PaneSelectMode | null
}) {
  const macrosReason = useMenuReason(controls.macrosBlocked ?? null)
  const newTabReason = useMenuReason(controls.newTabBlocked ?? null)
  const theaterRow = controls.theater && !theater ? controls.theater : null
  // A folded theater control while theater is already on has no row, so with
  // nothing else to show the group renders nothing.
  if (!controls.newTab && !theaterRow && !controls.macros && !selectMode) return null
  return (
    <>
      <DropdownMenuGroup>
        <DropdownMenuLabel>{MENU_GROUP_LABELS.pane}</DropdownMenuLabel>
        {selectMode ? (
          // While the select-text mode is on, every anchor of this menu offers
          // the way out, beside the Done of the flap's and the pill's cluster.
          <DropdownMenuItem onClick={selectMode.active ? selectMode.done : selectMode.enter}>
            {selectMode.active ? <Check /> : <TextSelect />}
            {selectMode.active ? "Done selecting text" : "Select text"}
          </DropdownMenuItem>
        ) : null}
        {controls.newTab ? (
          <>
            <DropdownMenuItem
              disabled={newTabReason.text !== null}
              aria-describedby={newTabReason.describedBy}
              onClick={controls.newTab}
            >
              <Plus />
              New tab…
            </DropdownMenuItem>
            <MenuItemReason reason={newTabReason} />
          </>
        ) : null}
        {theaterRow ? (
          <DropdownMenuItem onClick={theaterRow}>
            <Maximize2 />
            Theater
          </DropdownMenuItem>
        ) : null}
        {controls.macros ? (
          <>
            <DropdownMenuItem
              disabled={macrosReason.text !== null}
              aria-describedby={macrosReason.describedBy}
              onClick={controls.macros}
            >
              <SquareSlash />
              Macros…
            </DropdownMenuItem>
            <MenuItemReason reason={macrosReason} />
          </>
        ) : null}
      </DropdownMenuGroup>
      <DropdownMenuSeparator />
    </>
  )
}
