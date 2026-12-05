import { Folder } from "lucide-react"
import { useId, useRef, useState, type ReactNode } from "react"

import { EllipsisMenuTrigger } from "@/components/EllipsisMenuTrigger"
import {
  DropdownMenu,
  DropdownMenuContent,
} from "@/components/ui/dropdown-menu"
import { EmptyState } from "@/components/ui/empty"
import { InlineCode } from "@/components/ui/inline-code"
import { ScrollListRows } from "@/components/ui/scroll-list"
import { MatchHighlight } from "@/components/MatchHighlight"
import { ModalGroupHeading } from "@/components/modal"
import { type ProjectListRow, type ProjectSearch } from "@/components/projectSearch"
import { matchCharRanges } from "@/lib/searchMatch"
import { FOCUS_RING, PICK_ROW } from "@/lib/focusRing"
import {
  REVEAL_ROW,
} from "@/lib/hoverReveal"
import { cn } from "@/lib/utils"

/** The rows of a project list, each with the project's `⋯` menu. The caller
 * hands the rows over already in order and puts this in the part that scrolls. */
export function ProjectRows({
  search,
  heading,
  onPick,
  menu,
}: {
  search: ProjectSearch
  heading?: string
  onPick?: (id: string) => void
  menu: (id: string) => ReactNode
}) {
  const { query, filtered, pick } = search
  // Which row's menu is open. Controlled so a click on the row can open the
  // same menu its `⋯` does.
  const [menuOpenId, setMenuOpenId] = useState<string | null>(null)
  return (
    <>
      {heading ? <ModalGroupHeading>{heading}</ModalGroupHeading> : null}
      {filtered.length === 0 ? (
        <EmptyState
          size="compact"
          title={
            query.trim() === "" ? (
              "No projects yet."
            ) : (
              <>
                No projects match <InlineCode>{query}</InlineCode>.
              </>
            )
          }
        />
      ) : (
        <ScrollListRows gap="none" semantics="none">
          {filtered.map((row) => (
            <ProjectRow
              key={row.id}
              row={row}
              onPick={onPick}
              pickId={pick.rowId(row.id)}
              active={pick.shownKey === row.id}
              menuOpen={menuOpenId === row.id}
              setMenuOpen={(open) => setMenuOpenId(open ? row.id : null)}
              menu={menu}
              needle={query.trim().toLowerCase()}
            />
          ))}
        </ScrollListRows>
      )}
    </>
  )
}

function ProjectRow({
  row,
  onPick,
  pickId,
  active,
  menuOpen,
  setMenuOpen,
  menu,
  needle,
}: {
  row: ProjectListRow
  onPick?: (id: string) => void
  pickId: string
  // The row Enter in the search field would pick, while the field has focus.
  active: boolean
  menuOpen: boolean
  setMenuOpen: (open: boolean) => void
  menu: (id: string) => ReactNode
  needle: string
}) {
  const nameId = useId()
  const labelId = useId()
  const detailId = useId()
  const triggerRef = useRef<HTMLButtonElement>(null)
  const closedByItem = useRef(false)
  // Snapshot menuOpen on pointerdown capture: outside-press closes the menu
  // before onClick runs, so onClick alone would immediately reopen it.
  const openAtPress = useRef(false)
  const opensMenu = onPick === undefined
  const describedBy = [row.label ? labelId : null, row.detail ? detailId : null]
    .filter((id): id is string => id !== null)
    .join(" ")

  return (
    <div
      data-testid="project-row"
      data-name={row.name}
      data-active={active ? "" : undefined}
      className={cn(
        "flex items-center gap-2 rounded-md px-2 transition-colors max-md:min-h-10 pointer-coarse:min-h-10",
        REVEAL_ROW,
        "hover:bg-accent/60 has-[[data-popup-open]]:bg-accent/60",
        active && PICK_ROW,
      )}
    >
      <button
        type="button"
        id={pickId}
        aria-labelledby={nameId}
        aria-describedby={describedBy || undefined}
        aria-haspopup={opensMenu ? "menu" : undefined}
        aria-expanded={opensMenu ? menuOpen : undefined}
        onPointerDownCapture={() => {
          openAtPress.current = menuOpen
        }}
        onKeyDown={() => {
          openAtPress.current = false
        }}
        onClick={() => {
          if (onPick) return onPick(row.id)
          const wasOpen = openAtPress.current || menuOpen
          openAtPress.current = false
          setMenuOpen(!wasOpen)
        }}
        // Stretches to the row's 40px touch height; row/list padding leaves room for FOCUS_RING.
        className={cn(
          "flex min-w-0 flex-1 items-center gap-2.5 self-stretch rounded-md border border-transparent py-2 text-left",
          FOCUS_RING,
        )}
      >
        <Folder className="mt-0.5 size-4 shrink-0 self-start text-muted-foreground" />
        <span className="flex min-w-0 flex-1 flex-col gap-0.5">
          <span className="flex min-w-0 items-center gap-2">
            <span id={nameId} className="min-w-0 flex-1 truncate text-sm">
              <MatchHighlight text={row.name} ranges={matchCharRanges(row.name, [needle])} />
            </span>
            {row.label ? (
              <span
                id={labelId}
                className="shrink-0 font-mono text-xs text-muted-foreground"
              >
                {row.label}
              </span>
            ) : null}
          </span>
          {row.detail ? <span id={detailId}>{row.detail}</span> : null}
        </span>
      </button>
      <DropdownMenu
        open={menuOpen}
        onOpenChange={(open, details) => {
          closedByItem.current = !open && details.reason === "item-press"
          setMenuOpen(open)
        }}
      >
        <EllipsisMenuTrigger
          ref={triggerRef}
          placement="row"
          reveal="hover-or-focus"
          aria-label="Project actions"
        />
        <DropdownMenuContent
          align="end"
          // On item press, defer focus return so a newly opened dialog keeps
          // focus; on Escape or bare-page clicks, return focus to the trigger.
          finalFocus={() => {
            if (!closedByItem.current) return focusBelongsToMenuOrNothing()
            refocusTriggerIfUnclaimed(triggerRef.current)
            return false
          }}
        >
          {menu(row.id)}
        </DropdownMenuContent>
      </DropdownMenu>
    </div>
  )
}

function focusBelongsToMenuOrNothing(): boolean {
  const active = document.activeElement
  if (!active || active === document.body) return true
  return active.closest('[data-slot="dropdown-menu-content"]') !== null
}

// After an item press, hand focus back to the row's trigger only if nothing took
// it: a project dialog the item opened owns focus the moment it has it, and a
// dialog that focuses later still wins, because this only acts on an unfocused
// page. Two frames, so the menu has finished closing first.
function refocusTriggerIfUnclaimed(trigger: HTMLElement | null): void {
  requestAnimationFrame(() =>
    requestAnimationFrame(() => {
      if (!trigger?.isConnected) return
      const active = document.activeElement
      if (active === null || active === document.body) trigger.focus()
    }),
  )
}
