import { ExternalLink, FileCode2, X } from "lucide-react"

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
  standaloneEditorHash,
  useDux,
} from "@/lib/store"
import { ownerSessionId } from "@/lib/terminalOwner"
import { spineListsTerminal } from "@/lib/terminals"
import type { TerminalOwnerRef } from "@/lib/store"

// The terminal's own actions, the twin of `AgentActionsMenu`. Never rendered on
// its own: `PaneMenuBody` is the menu and this is the group inside it about the
// terminal, so the pane's input group lives in that wrapper, above these rows.
//
// The wrapper uses it as the whole body of a project or standalone terminal's
// menu, and as a labelled group beneath an agent's actions when the pane is one
// of that agent's companion terminals.
//
// Streaming the terminal is the row's own click and is deliberately not
// repeated here. Close stays in the menu rather than becoming an inline X, so
// the destructive action keeps its confirm flow and misclick-safe treatment.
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
  // The editor's root is the directory this terminal was SPAWNED in, and a
  // terminal owned by an agent is sent to that agent's editor instead: same
  // worktree, and the agent's editor is the one with the git surface.
  // `editorRootForTarget` is what decides that.
  const editorRoot = editorRootForTarget({ kind: "terminal", terminalId, owner })
  // A terminal just created is on screen before the workspace lists it, and
  // its close confirm has nothing to confirm until then, so Close… waits.
  const terminals = useDux().spine?.terminals
  const listed = spineListsTerminal(terminals, terminalId)
  // Close… closes every tab of a terminal row, through one confirmation.
  const row = terminals?.find((t) => t.id === terminalId)?.row
  const closeRow = row !== undefined && row.tab_count > 1 ? row.id : null
  // Closing changes the row the terminal belongs to: its agent's, or its own.
  const sessionId = ownerSessionId(owner)
  const changeReason = usePartChangeReason()(
    sessionId !== null ? { sessionId } : { terminalId },
  )
  // Said here unless a menu above already says it: an agent's terminal sits
  // under the agent's menu, which says it at its head, and Close… names that.
  const closeReason = useMenuReason(reasonAbove === undefined ? changeReason : null)
  return (
    <DropdownMenuGroup>
      {/* Inside the group rather than above it: the primitive's label part reads
          its group from context, and the grouping is also what a screen reader
          announces the heading as. Always present: under an agent's actions an
          unlabelled Close… reads as closing the agent, and a terminal's own menu
          carries the same heading so the two cannot say different things. */}
      <DropdownMenuLabel>{MENU_GROUP_LABELS.terminal}</DropdownMenuLabel>
      {editorEntries ? (
        <>
          {/* The in-app overlay is desktop-only, so on a phone its item would be a
              dead no-op and the row is hidden rather than offered. */}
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
      {/* Neutral color per the destructive convention: the `…` plus
          ConfirmDeleteTerminalDialog are the danger signal. */}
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
