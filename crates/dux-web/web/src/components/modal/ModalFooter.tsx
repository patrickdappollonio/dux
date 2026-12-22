import { useId, useLayoutEffect, useRef } from "react"
import type { MouseEvent, ReactNode, Ref, RefObject } from "react"

import { ExplainedWhenDisabled } from "@/components/ExplainedWhenDisabled"
import { ActionButton as FamilyButton, purposeLook, type ButtonPurpose } from "@/components/ui/action-button"
import { Button } from "@/components/ui/button"
import { cn } from "@/lib/utils"

import { DIALOG_ACTION_PURPOSE } from "./dialogAction"
import { COVER_BOTTOM_INSET } from "./layout"
import type { ModalAction, ModalDoor, ModalLeadingAction, ModalTone } from "./types"

/** The button that only leaves: a confirm's or a form's Cancel, a report's Close. */
export interface SafeButton {
  label: string
  onSelect: () => void
  /** The modal is busy: the button takes no press and keeps its focus. */
  inert: boolean
}

function BarAction({
  action,
  stacked,
  modalBusy,
  cellClassName,
}: {
  action: ModalAction
  stacked: boolean
  modalBusy: boolean
  cellClassName?: string
}) {
  const reason = action.disabledReason ?? null
  const purpose = PURPOSE[action.tone]
  const width = stacked ? "fill" : "fit"
  return (
    <ExplainedWhenDisabled
      disabled={reason !== null}
      hint={reason}
      className={cn("rounded-lg", cellClassName)}
    >
      {/* An address unless a reason takes it away; while the modal is busy it
        * stays the same anchor, without its address, so it keeps its focus. */}
      {action.href !== undefined && reason === null ? (
        <FamilyButton
          purpose={purpose}
          icon={action.icon}
          width={width}
          href={action.href}
          newTab
          disabled={modalBusy}
          onClick={() => action.onSelect?.()}
        >
          {action.label}
        </FamilyButton>
      ) : (
        <FamilyButton
          purpose={purpose}
          icon={action.icon}
          width={width}
          loading={action.busy}
          // Only a reason takes the button out of the tab order: its wrapper
          // takes the focus then. A busy one keeps the focus it has.
          disabled={reason !== null || modalBusy}
          focusableWhenDisabled={reason === null}
          onClick={(event: MouseEvent) => {
            // Ignore the second click of a double click so it cannot confirm a
            // destructive action that just appeared under the pointer.
            if (action.tone === "destructive" && event.detail > 1) return
            action.onSelect?.()
          }}
        >
          {action.label}
        </FamilyButton>
      )}
    </ExplainedWhenDisabled>
  )
}

const PURPOSE = {
  primary: "primary",
  destructive: "danger",
  plain: "standard",
} as const satisfies Record<ModalTone, ButtonPurpose>

// A form's leading action, drawn by the button family. Unavailable without a
// reason, it is a plain disabled button that Tab skips.
function FamilyActionButton({
  action,
  buttonRef,
  modalBusy,
  cellClassName,
}: {
  action: ModalLeadingAction
  buttonRef?: RefObject<HTMLButtonElement | null>
  modalBusy: boolean
  cellClassName?: string
}) {
  const reason = action.disabledReason ?? null
  const unavailable = reason !== null || action.disabled === true || modalBusy
  const fallback = useRef<HTMLButtonElement | null>(null)
  const own = buttonRef ?? fallback
  // A disabled button drops its focus to the page; Cancel stays focusable while
  // the modal is busy, so the keyboard stays in the footer.
  useLayoutEffect(() => {
    const button = own.current
    if (!unavailable || button === null || document.activeElement !== button) return
    button
      .closest('[data-slot="modal-footer"]')
      ?.querySelector<HTMLElement>("[data-modal-safe]")
      ?.focus()
  }, [unavailable, own])
  return (
    <ExplainedWhenDisabled
      disabled={reason !== null}
      hint={reason}
      className={cn("rounded-lg", cellClassName)}
    >
      <FamilyButton
        ref={own}
        purpose={PURPOSE[action.tone]}
        icon={action.icon}
        disabled={unavailable}
        onClick={(event: MouseEvent) => {
          if (action.tone === "destructive" && event.detail > 1) return
          action.onSelect?.()
        }}
      >
        {action.label}
      </FamilyButton>
    </ExplainedWhenDisabled>
  )
}

function SafeFooterButton({
  safe,
  buttonRef,
  stacked,
  cellClassName,
}: {
  safe: SafeButton
  buttonRef?: Ref<HTMLButtonElement>
  stacked: boolean
  cellClassName?: string
}) {
  // Wrapped like an action so that every footer button is the same kind of
  // grid cell, whichever it is.
  return (
    <span className={cn("inline-flex rounded-lg", cellClassName)}>
      <FamilyButton
        ref={buttonRef}
        data-modal-safe=""
        purpose="standard"
        width={stacked ? "fill" : "fit"}
        disabled={safe.inert}
        focusableWhenDisabled
        onClick={safe.onSelect}
      >
        {safe.label}
      </FamilyButton>
    </span>
  )
}

/** Footer for confirm, form, and report modals: row layout with the main
 * button last, or a two-column stack that puts the safe button on its own row when three buttons appear. */
export function ModalFooter({
  stacked,
  cover,
  safe,
  safeRef,
  safeEnds,
  leading,
  formLeading = [],
  formLeadingRef,
  actions,
  note,
  busy,
}: {
  stacked: boolean
  cover: boolean
  safe: SafeButton | null
  safeRef?: Ref<HTMLButtonElement>
  /** The safe button is the main one and ends the row: a report's Close. */
  safeEnds: boolean
  /** Actions that start the row, apart from the rest: a report's destructive ones. */
  leading: readonly ModalAction[]
  /** A form's starting actions: drawn by the button family, and on a row of their own when stacked. */
  formLeading?: readonly ModalLeadingAction[]
  formLeadingRef?: RefObject<HTMLButtonElement | null>
  /** In reading order; the last is the main one unless the safe button is. */
  actions: readonly ModalAction[]
  note?: ReactNode
  busy: boolean
}) {
  // A form's starting actions on a row of their own leave the rest laid out as without them.
  const rest = leading.length + actions.length + (safe === null ? 0 : 1)
  const count = rest + formLeading.length
  if (count === 0) return null
  const hasNote = note !== undefined && note !== null && note !== false
  const cell = (wide: boolean, first: boolean) =>
    stacked
      ? wide
        ? "col-span-2"
        : undefined
      : first
        ? cn("order-first", !hasNote && "mr-auto")
        : undefined
  const safeFirst = stacked ? rest === 2 : !safeEnds
  const safeButton =
    safe === null ? null : (
      <SafeFooterButton
        key="safe"
        safe={safe}
        buttonRef={safeRef}
        stacked={stacked}
        cellClassName={cell(rest !== 2, false)}
      />
    )
  return (
    <div
      data-slot="modal-footer"
      className={cn(
        "flex shrink-0 border-t bg-muted/50",
        stacked
          ? cn("flex-col gap-2 px-4 pt-3", cover ? COVER_BOTTOM_INSET : "rounded-b-xl pb-4")
          : "items-center justify-end gap-2 rounded-b-xl p-4",
      )}
    >
      {hasNote ? (
        <div className={cn("min-w-0 text-xs text-muted-foreground", !stacked && "mr-auto")}>
          {note}
        </div>
      ) : null}
      {/* In a row the buttons are the footer's own flex items. */}
      <div className={stacked ? "grid grid-cols-2 gap-3" : "contents"}>
        {formLeading.map((action, index) => (
          <FamilyActionButton
            key={`form-leading-${index}`}
            action={action}
            buttonRef={index === 0 ? formLeadingRef : undefined}
            modalBusy={busy}
            cellClassName={cell(true, index === 0)}
          />
        ))}
        {leading.map((action, index) => (
          <BarAction
            key={`leading-${index}`}
            action={action}
            stacked={stacked}
            modalBusy={busy}
            cellClassName={cell(rest === 1, index === 0)}
          />
        ))}
        {safeFirst ? safeButton : null}
        {actions.map((action, index) => (
          <BarAction
            key={index}
            action={action}
            stacked={stacked}
            modalBusy={busy}
            cellClassName={cell(rest === 1, false)}
          />
        ))}
        {safeFirst ? null : safeButton}
      </div>
    </div>
  )
}

const DOOR_COLUMNS = { 1: "grid-cols-1", 2: "grid-cols-2", 3: "grid-cols-3", 4: "grid-cols-4" } as const

// A phone gives each door a row; a computer fills rows of two to four, the
// narrowest that leaves no door alone on the last row.
function doorColumns(count: number, phone: boolean): keyof typeof DOOR_COLUMNS {
  if (phone || count === 1) return 1
  return ([2, 3, 4] as const).find((columns) => count % columns !== 1) ?? 2
}

/** A picker's footer. Its doors leave the list for another place in the app
 * rather than pick from it. */
export function ModalDoors({
  doors,
  phone,
  cover,
}: {
  doors: readonly ModalDoor[]
  phone: boolean
  cover: boolean
}) {
  // Outlined doors sit a gap apart, so an imprecise press cannot hit the
  // neighbour; a phone gives each a row of its own.
  return (
    <div
      data-slot="modal-footer"
      className={cn(
        "grid shrink-0 gap-2 border-t px-4 pt-3",
        DOOR_COLUMNS[doorColumns(doors.length, phone)],
        cover ? COVER_BOTTOM_INSET : "pb-4",
      )}
    >
      {doors.map((door, index) => (
        <DoorButton key={index} door={door} phone={phone} />
      ))}
    </div>
  )
}

// A door leaves the list for another place, so it is a button like any other
// action of the dialog: its icon and words at the left edge of the cell.
function DoorButton({ door, phone }: { door: ModalDoor; phone: boolean }) {
  const reason = door.disabledReason ?? null
  if (door.description !== undefined) {
    return <DescribedDoorButton door={door} description={door.description} reason={reason} />
  }
  return (
    <ExplainedWhenDisabled disabled={reason !== null} hint={reason} className="min-w-0">
      <FamilyButton
        purpose={DIALOG_ACTION_PURPOSE}
        size="lg"
        // A phone gives each door a row of its own, where a long label wraps.
        width={phone ? "rowWrap" : "row"}
        icon={door.icon}
        disabled={reason !== null}
        onClick={door.onSelect}
      >
        {door.label}
      </FamilyButton>
    </ExplainedWhenDisabled>
  )
}

// The look of a launcher dropdown entry, drawn as the dialog's outlined button:
// the title, and the line under it that wraps. The title alone names the
// button, and the line is what a screen reader hears as its description.
function DescribedDoorButton({
  door,
  description,
  reason,
}: {
  door: ModalDoor
  description: string
  reason: string | null
}) {
  const titleId = useId()
  const descriptionId = useId()
  const look = purposeLook(DIALOG_ACTION_PURPOSE, "lg", false)
  const Icon = door.icon
  return (
    <ExplainedWhenDisabled disabled={reason !== null} hint={reason} className="min-w-0">
      <Button
        variant={look.variant}
        size={look.size}
        className={cn(
          look.className,
          "h-auto min-h-10 w-full min-w-0 items-start justify-start gap-2.5 py-2 text-left whitespace-normal",
        )}
        aria-labelledby={titleId}
        aria-describedby={descriptionId}
        disabled={reason !== null}
        onClick={door.onSelect}
      >
        <Icon data-icon="inline-start" className="mt-0.5" />
        <span className="flex min-w-0 flex-col gap-px">
          <span id={titleId}>{door.label}</span>
          <span id={descriptionId} className="text-xs leading-snug font-normal text-muted-foreground">
            {description}
          </span>
        </span>
      </Button>
    </ExplainedWhenDisabled>
  )
}
