import { SquareTerminal, X } from "lucide-react"

import { MenuReasonsHead } from "@/components/MenuReason"
import { TabPill } from "@/components/TabStrip"
import { WorkingGlyph } from "@/components/WorkingGlyph"
import { DropdownMenuContent, DropdownMenuItem } from "@/components/ui/dropdown-menu"
import { useMenuReason } from "@/hooks/use-menu-reason"
import { usePillSort } from "@/hooks/use-pill-sort"
import type { TerminalView } from "@/lib/types"

export function TerminalTabPill({
  terminal,
  label,
  active,
  onSelect,
  onClose,
  changeReason,
  withMenu = true,
  closeOnMiddleClick = false,
}: {
  terminal: TerminalView
  label: string
  active: boolean
  onSelect: () => void
  onClose: () => void
  /** Why nothing here may change the row, or null when it may. */
  changeReason: string | null
  /** False for a terminal the workspace does not list yet: its close confirm
   * has nothing to show until it does. */
  withMenu?: boolean
  closeOnMiddleClick?: boolean
}) {
  const sort = usePillSort(terminal.id)
  const reason = useMenuReason(changeReason)
  const blocked = changeReason !== null
  return (
    <TabPill
      data-cue-key={terminal.id}
      active={active}
      sort={sort}
      onSelect={onSelect}
      // The press is cancelled so the browser starts no autoscroll or paste; the
      // target check keeps a middle click in the ⋯ menu's portal out of it.
      onMouseDown={
        closeOnMiddleClick
          ? (e) => {
              if (e.button === 1) e.preventDefault()
            }
          : undefined
      }
      onAuxClick={
        closeOnMiddleClick
          ? (e) => {
              if (e.button !== 1 || !e.currentTarget.contains(e.target as Node)) return
              if (!blocked) onClose()
            }
          : undefined
      }
      icon={
        <WorkingGlyph
          icon={SquareTerminal}
          working={terminal.working && !terminal.typing}
          className="size-3.5"
        />
      }
      label={label}
      menu={
        withMenu
          ? {
              label: "Terminal actions",
              content: (
                <DropdownMenuContent align="start" onClick={(e) => e.stopPropagation()}>
                  <MenuReasonsHead reasons={[reason]} />
                  <DropdownMenuItem
                    disabled={blocked}
                    aria-describedby={reason.describedBy}
                    onClick={onClose}
                  >
                    <X />
                    Close terminal…
                  </DropdownMenuItem>
                </DropdownMenuContent>
              ),
            }
          : undefined
      }
    />
  )
}
