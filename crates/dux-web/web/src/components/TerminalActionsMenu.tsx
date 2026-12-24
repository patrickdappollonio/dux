import { ExternalLink, FileCode2, OctagonX, X } from "lucide-react"

import { MenuItemReason } from "@/components/MenuReason"
import { useMenuReason, type MenuReasonHandle } from "@/hooks/use-menu-reason"
import {
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
} from "@/components/ui/dropdown-menu"
import { usePartChangeReason } from "@/hooks/use-agent-active-elsewhere"
import { MENU_GROUP_LABELS } from "@/lib/menuGroupLabels"
import { editorRootForTarget } from "@/lib/editorRoot"
import { EDITOR_TAB_REL } from "@/lib/openerPage"
import {
  openDeleteTerminal,
  openDeleteTerminalRow,
  openEditor,
  openForceStopClosing,
  standaloneEditorHash,
  useDux,
} from "@/lib/store"
import { ownerSessionId } from "@/lib/terminalOwner"
import { closingTerminalOf, closingTerminalsOf, rowClosingTerminals } from "@/lib/closing"
import { spineListsTerminal } from "@/lib/terminals"
import type { TerminalOwnerRef } from "@/lib/store"

/** Menu group for a terminal's actions, rendered inside `PaneMenuBody` alone
 * or beneath `AgentActionsMenu` for a companion terminal. */
export function TerminalActionsMenu({
  terminalId,
  owner,
  editorEntries = true,
  reasonAbove,
}: {
  terminalId: string
  owner: TerminalOwnerRef
  /** False where the menu already carries the editor entries for the same root,
   * so none is listed twice: an agent's menu over its own companion terminal. */
  editorEntries?: boolean
  /** The reason a menu above this group already says for the agent's row: Close…
   * names that line rather than saying it a second time. */
  reasonAbove?: MenuReasonHandle
}) {
  const editorRoot = editorRootForTarget({ kind: "terminal", terminalId, owner })
  // A terminal just created is on screen before the workspace lists it, and
  // its close confirm has nothing to confirm until then, so Close… waits.
  const spine = useDux().spine
  const terminals = spine?.terminals
  const listed = spineListsTerminal(terminals, terminalId)
  // Close… closes every tab of a terminal row, through one confirmation, its
  // tabs already closing counted with it.
  const row = terminals?.find((t) => t.id === terminalId)?.row
  const drawnTabs =
    row === undefined
      ? 1
      : row.tab_count + rowClosingTerminals(closingTerminalsOf(spine), row.id).length
  const closeRow = row !== undefined && drawnTabs > 1 ? row.id : null
  const sessionId = ownerSessionId(owner)
  const changeReason = usePartChangeReason()(
    sessionId !== null ? { sessionId } : { terminalId },
  )
  const closeReason = useMenuReason(reasonAbove === undefined ? changeReason : null)
  // A closing terminal has no shell for an editor to find its folder by; what
  // is left to do to it is to stop it now, as its card offers, or to close its
  // whole row while the row still has open tabs, which force-stops it too.
  const closing = closingTerminalOf(spine, terminalId)
  if (closing !== undefined) {
    const closingRow = closing.row?.id
    const openRow =
      closingRow !== undefined && terminals?.some((t) => t.row?.id === closingRow) === true
        ? closingRow
        : null
    return (
      <DropdownMenuGroup>
        <DropdownMenuLabel>{MENU_GROUP_LABELS.terminal}</DropdownMenuLabel>
        <DropdownMenuItem
          disabled={changeReason !== null}
          aria-describedby={closeReason.describedBy ?? reasonAbove?.describedBy}
          onClick={() => openForceStopClosing({ kind: "terminal", terminalId })}
        >
          <OctagonX />
          Force stop…
        </DropdownMenuItem>
        {openRow !== null ? (
          <DropdownMenuItem
            disabled={changeReason !== null}
            aria-describedby={closeReason.describedBy ?? reasonAbove?.describedBy}
            onClick={() => openDeleteTerminalRow(openRow)}
          >
            <X />
            Close…
          </DropdownMenuItem>
        ) : null}
        <MenuItemReason reason={closeReason} />
      </DropdownMenuGroup>
    )
  }
  return (
    <DropdownMenuGroup>
      {/* Placed inside `DropdownMenuGroup` so the primitive binds the heading
          context and keeps `Close…` scoped under "Terminal" in agent menus too. */}
      <DropdownMenuLabel>{MENU_GROUP_LABELS.terminal}</DropdownMenuLabel>
      {editorEntries ? (
        <>
          {/* Hidden on phones where the in-app editor overlay does not exist. */}
          <DropdownMenuItem
            className="max-md:hidden"
            onClick={() => openEditor(editorRoot)}
          >
            <FileCode2 />
            Open editor here
          </DropdownMenuItem>
          {/* A real anchor, so a long-press keeps its native open-in-new-tab. */}
          <DropdownMenuItem
            render={
              <a
                href={standaloneEditorHash(editorRoot)}
                target="_blank"
                rel={EDITOR_TAB_REL}
              />
            }
          >
            <ExternalLink />
            Open editor in new tab
          </DropdownMenuItem>
        </>
      ) : null}
      {listed ? (
        <>
          <DropdownMenuItem
            disabled={changeReason !== null}
            aria-describedby={closeReason.describedBy ?? reasonAbove?.describedBy}
            onClick={() =>
              closeRow === null ? openDeleteTerminal(terminalId) : openDeleteTerminalRow(closeRow)
            }
          >
            <X />
            Close…
          </DropdownMenuItem>
          <MenuItemReason reason={closeReason} />
        </>
      ) : null}
    </DropdownMenuGroup>
  )
}
