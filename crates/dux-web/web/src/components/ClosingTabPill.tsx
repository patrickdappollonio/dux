import { OctagonX } from "lucide-react"

import { ClosingGlyph } from "@/components/ClosingGlyph"
import { MenuReasonsHead } from "@/components/MenuReason"
import { RowStateWord } from "@/components/RowStateWord"
import { TabPill } from "@/components/TabStrip"
import { DropdownMenuContent, DropdownMenuItem } from "@/components/ui/dropdown-menu"
import { useMenuReason } from "@/hooks/use-menu-reason"
import { CLOSING_WORD } from "@/lib/flatTerminals"

/** The pill of a closing agent tab or terminal: never dragged; picking it
 * shows its closing card, and its one action, Force stop…, also answers a
 * middle click. */
export function ClosingTabPill({
  id,
  label,
  active,
  onSelect,
  menuLabel,
  changeReason,
  onForceStop,
}: {
  id: string
  label: string
  /** Whether its closing card is the thing on screen. */
  active: boolean
  /** Shows its closing card. */
  onSelect: () => void
  /** What a screen reader calls its `⋯`, as the strip's open pills' are called. */
  menuLabel: string
  /** Why nothing here may change the row, or null when it may. */
  changeReason: string | null
  onForceStop: () => void
}) {
  const reason = useMenuReason(changeReason)
  const blocked = changeReason !== null
  return (
    <TabPill
      data-closing-pill={id}
      active={active}
      onSelect={onSelect}
      // The press is cancelled so the browser starts no autoscroll or paste; the
      // target check keeps a middle click in the ⋯ menu's portal out of it.
      onMouseDown={(e) => {
        if (e.button === 1) e.preventDefault()
      }}
      onAuxClick={(e) => {
        if (e.button !== 1 || !e.currentTarget.contains(e.target as Node)) return
        if (!blocked) onForceStop()
      }}
      icon={<ClosingGlyph size="pill" />}
      label={label}
      // Outside the label's cut, so a long label never hides the state.
      marker={<RowStateWord word={CLOSING_WORD} working={false} />}
      menu={{
        label: menuLabel,
        content: (
          <DropdownMenuContent align="start" onClick={(e) => e.stopPropagation()}>
            <MenuReasonsHead reasons={[reason]} />
            <DropdownMenuItem
              disabled={blocked}
              aria-describedby={reason.describedBy}
              onClick={onForceStop}
            >
              <OctagonX />
              Force stop…
            </DropdownMenuItem>
          </DropdownMenuContent>
        ),
      }}
    />
  )
}
