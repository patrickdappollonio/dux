import { useLayoutEffect, type ReactNode } from "react"
import { Menu as MenuPrimitive } from "@base-ui/react/menu"

import { reasonWords, type MenuReasonHandle } from "@/hooks/use-menu-reason"
import { renderProse } from "@/lib/prose"
import { cn } from "@/lib/utils"

// Inline menu reasons for disabled items (disabled items take no pointer/hover).
// Rendered as an empty Menu.Group + GroupLabel so arrow keys skip it.

const LINE =
  "px-1.5 py-1 text-xs font-medium text-muted-foreground md:max-w-64"

function ReasonLine({ reason, beneathItem }: { reason: MenuReasonHandle; beneathItem: boolean }) {
  const { drawnAs, id } = reason
  useLayoutEffect(() => drawnAs(id), [drawnAs, id])
  if (reason.text === null) return null
  return (
    <MenuPrimitive.Group data-slot="menu-reason-group">
      <MenuPrimitive.GroupLabel
        id={id}
        data-slot="menu-reason"
        className={cn(LINE, beneathItem && "pl-7")}
      >
        {typeof reason.text === "string" ? reason.text : renderProse(reason.text)}
      </MenuPrimitive.GroupLabel>
    </MenuPrimitive.Group>
  )
}

// A handle whose sentence another handle already says: it draws nothing and
// names that line instead.
function EchoOf({ reason, line }: { reason: MenuReasonHandle; line: MenuReasonHandle }) {
  const { drawnAs } = reason
  const lineId = line.id
  useLayoutEffect(() => drawnAs(lineId), [drawnAs, lineId])
  return null
}

function Lines({ reasons }: { reasons: readonly MenuReasonHandle[] }) {
  const said = new Map<string, MenuReasonHandle>()
  const parts: ReactNode[] = []
  for (const reason of reasons) {
    if (reason.text === null) continue
    const words = reasonWords(reason.text)
    const first = said.get(words)
    if (first === undefined) {
      said.set(words, reason)
      parts.push(<ReasonLine key={reason.id} reason={reason} beneathItem={false} />)
    } else if (first.id !== reason.id) {
      parts.push(<EchoOf key={reason.id} reason={reason} line={first} />)
    }
  }
  return parts.length === 0 ? null : <>{parts}</>
}

const anyShown = (reasons: readonly MenuReasonHandle[]) => reasons.some((r) => r.text !== null)

function ReasonSeparator() {
  return (
    <MenuPrimitive.Separator
      data-slot="menu-reason-separator"
      className="-mx-1 my-1 h-px bg-border"
    />
  )
}

/** Deduplicated menu-level reasons at the top of a menu, followed by a separator. */
export function MenuReasonsHead({ reasons }: { reasons: readonly MenuReasonHandle[] }) {
  if (!anyShown(reasons)) return null
  return (
    <>
      <Lines reasons={reasons} />
      <ReasonSeparator />
    </>
  )
}

/**
 * Deduplicated reasons placed directly above a disabled menu group.
 * @param apart Adds a leading separator; omit when this group is first in the menu.
 */
export function MenuGroupReason({
  reasons,
  apart = false,
}: {
  reasons: readonly MenuReasonHandle[]
  apart?: boolean
}) {
  if (!anyShown(reasons)) return null
  return (
    <>
      {apart ? <ReasonSeparator /> : null}
      <Lines reasons={reasons} />
    </>
  )
}

/** The reason only one item has, placed right after that item. */
export function MenuItemReason({ reason }: { reason: MenuReasonHandle }) {
  return <ReasonLine reason={reason} beneathItem />
}
