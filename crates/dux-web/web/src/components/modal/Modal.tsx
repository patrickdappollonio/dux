import { ChevronLeft, X } from "lucide-react"
import { useContext, useEffect, useLayoutEffect, useRef, useState, type ReactNode, type Ref } from "react"

import { ConfirmDiscardEditsDialog } from "@/components/ConfirmDiscardEditsDialog"
import { ActionButton } from "@/components/ui/action-button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogTitle,
} from "@/components/ui/dialog"
import { ScrollArea } from "@/components/ui/scroll-area"
import { SearchField } from "@/components/ui/search-field"
import { useIsCoarsePointer } from "@/hooks/use-coarse-pointer"
import { useIsMobile } from "@/hooks/use-mobile"
import { cn } from "@/lib/utils"

import { closeReasonFrom } from "./closeReason"
import { focusTarget, isTextEntry } from "./focus"
import {
  CARD_ANCHOR,
  CARD_HEIGHT,
  CARD_WIDTH,
  COVER_BOTTOM_INSET,
  FIELD_TEXT_SIZE,
  modalPresentation,
} from "./layout"
import { DIALOG_ACTION_PURPOSE } from "./dialogAction"
import { ModalDoors, ModalFooter, type SafeButton } from "./ModalFooter"
import { RowReasonContext } from "./rowReason"
import type { ModalAction, ModalCloseReason, ModalProps, ModalRow, ModalSearch } from "./types"

/** Every modal in the web UI. The caller hands over its kind and its parts;
 * the kind decides how it is presented, focused, laid out and closed. */
export function Modal(props: ModalProps) {
  const phone = useIsMobile()
  const { onClose, kind } = props
  const vanished = props.vanished === true
  const open = props.open && !vanished
  const busy = props.busy === true
  const unsaved = kind === "form" ? (props.unsavedEdits ?? null) : null
  // The way out that raised the discard question, while it is up.
  const [asked, setAsked] = useState<ModalCloseReason | null>(null)
  const [wasOpen, setWasOpen] = useState(open)
  if (wasOpen !== open) {
    setWasOpen(open)
    if (!open) setAsked(null)
  }
  const placeFocus = useRef<(() => HTMLElement | null) | null>(null)
  // A Back that arrived while busy, answered once the modal is free: a way out,
  // or with no history entry of its own the step's Back.
  const backWaits = useRef<"leave" | "step" | null>(null)
  const [rowReason, setRowReason] = useState<string | null>(null)
  // Last focused control outside the footer, so "Keep editing" restores focus
  // there rather than on Cancel.
  const editing = useRef<HTMLElement | null>(null)
  const leaveWhileBusy = kind === "form" ? (props.leaveWhileBusy ?? null) : null
  const offersLeave = leaveWhileBusy !== null

  const leave = (reason: ModalCloseReason): boolean => {
    if (busy) {
      // A save that frees a modal offering Close while saving left it open to
      // show why it did not go, so a Back meanwhile is not answered later.
      if (reason === "back" && !offersLeave) backWaits.current = "leave"
      return false
    }
    if (asked !== null) {
      // Back abandons the question on top, as its Keep editing does.
      if (reason === "back") setAsked(null)
      return false
    }
    if (props.beforeClose?.(reason) === "stay") return false
    if (unsaved !== null && unsaved.changes > 0) {
      if (reason !== "back" || unsaved.setAside === undefined) {
        setAsked(reason)
        return false
      }
      unsaved.setAside()
    }
    onClose(reason)
    return true
  }

  const [busyLong, setBusyLong] = useState(false)
  if (busyLong && !busy) setBusyLong(false)
  useEffect(() => {
    if (!busy || !offersLeave) return
    const timer = setTimeout(() => setBusyLong(true), LEAVE_WHILE_BUSY_AFTER_MS)
    return () => clearTimeout(timer)
  }, [busy, offersLeave])

  useEffect(() => {
    if (props.open && vanished) onClose("vanished")
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [props.open, vanished])
  useEffect(() => {
    if (!open) backWaits.current = null
    const waiting = backWaits.current
    if (!open || busy || waiting === null) return
    backWaits.current = null
    if (waiting === "leave") leave("back")
    else if (props.kind !== "confirm") props.back?.onSelect()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, busy])

  // A field a busy modal, or a form whose submit is busy, disables drops its
  // focus to the page; once free and still open, focus goes back to that
  // field, or to the modal. Under a finger it never goes into a text field,
  // which would raise the keyboard.
  const coarse = useIsCoarsePointer()
  const popup = useRef<HTMLDivElement | null>(null)
  const waiting = busy || (kind === "form" && props.submit.busy === true)
  const waitingBefore = useRef(waiting)
  useEffect(() => {
    const freed = waitingBefore.current && !waiting
    waitingBefore.current = waiting
    if (!freed || !open) return
    const now = document.activeElement
    if (now !== null && now !== document.body) return
    const field = editing.current
    const back =
      field !== null &&
      field.isConnected &&
      popup.current?.contains(field) &&
      !field.matches(":disabled") &&
      !(coarse && isTextEntry(field))
        ? field
        : popup.current
    back?.focus({ preventScroll: true })
  }, [waiting, open, coarse])

  const presentation = modalPresentation(kind, phone)
  const frame = kind === "confirm" ? null : props
  const heldReason = rowReason ?? props.writeBlocked ?? null
  const parts = withRowReason(props, heldReason)
  const useReason = useContext(RowReasonContext)
  return (
    <>
      {props.row && useReason ? (
        <RowChangeReason row={props.row} useReason={useReason} onReason={setRowReason} />
      ) : null}
      <Dialog
        open={open}
        onOpenChange={(next, details) => {
          if (next) return
          const reason = closeReasonFrom(details.reason)
          // A close no person asked for is not a way out: `open` is the caller's.
          if (reason === null || !leave(reason)) details.cancel()
        }}
        onBack={() => !leave("back")}
        // With no entry of its own, Back is taken only as the step's own Back.
        onBackStep={() => {
          const back = frame?.back
          if (!back) return false
          if (busy) backWaits.current = "step"
          else back.onSelect()
          return true
        }}
        onOpenChangeComplete={(now) => {
          if (!now) props.onClosed?.()
        }}
        historyEntry={props.historyEntry !== false}
      >
        <DialogContent
          ref={popup}
          cover={presentation === "cover"}
          data-kind={kind}
          data-presentation={presentation}
          showCloseButton={false}
          destructive={kind === "confirm" && props.confirm.tone === "destructive"}
          finalFocus={props.finalFocus}
          // False leaves focus where it is; true would move it to the popup's
          // first control. Only a popup whose parts have not mounted gets that.
          initialFocus={() => (placeFocus.current === null ? true : (placeFocus.current() ?? false))}
          // Field Enter submits bypass the footer button's gate, so block them while
          // the modal or submit is busy or writes are locked.
          onKeyDownCapture={(event) => {
            // An Enter that ends an IME composition is the composition's: it
            // reaches no caller's handler, and its default stays so it commits.
            if (event.key === "Enter" && (event.nativeEvent.isComposing || event.keyCode === 229)) {
              event.stopPropagation()
              return
            }
            const held = busy || heldReason !== null || (kind === "form" && props.submit.busy === true)
            if (!held) return
            if (event.key !== "Enter" || !submitsOnEnter(event.target, event)) return
            if (event.target.closest('[data-slot="dialog-content"]') !== event.currentTarget) return
            event.preventDefault()
            event.stopPropagation()
          }}
          onFocus={(event) => {
            const target = event.target
            if (target.closest('[data-slot="modal-footer"]') === null) editing.current = target
          }}
          className={cn(
            FIELD_TEXT_SIZE,
            presentation === "card" &&
              cn(
                "flex flex-col gap-0 p-0",
                CARD_WIDTH[props.size ?? "sm"],
                CARD_HEIGHT[frame?.height ?? "content"],
                CARD_ANCHOR[frame?.anchor ?? "center"],
              ),
          )}
        >
          <ModalParts
            {...parts}
            phone={phone}
            leave={leave}
            closeWhileSaving={busy && busyLong ? leaveWhileBusy : null}
            onFocusTarget={(target) => {
              placeFocus.current = target
            }}
          />
        </DialogContent>
      </Dialog>
      {unsaved !== null ? (
        <ConfirmDiscardEditsDialog
          open={open && asked !== null}
          holder={unsaved.holder}
          changes={unsaved.changes}
          leaves={unsaved.leaves}
          onKeep={() => setAsked(null)}
          finalFocus={() => (editing.current?.isConnected ? editing.current : true)}
          onDiscard={() => {
            const reason = asked ?? "cancel"
            setAsked(null)
            onClose(reason)
          }}
        />
      ) : null}
    </>
  )
}

const LEAVE_WHILE_BUSY_AFTER_MS = 5000

function submitsOnEnter(
  target: EventTarget,
  keys: { ctrlKey: boolean; metaKey: boolean },
): target is HTMLElement {
  if (target instanceof HTMLTextAreaElement) return keys.ctrlKey || keys.metaKey
  return target instanceof HTMLInputElement
}

// Separate component so `useReason` runs only when the modal names a row.
function RowChangeReason({
  row,
  useReason,
  onReason,
}: {
  row: ModalRow
  useReason: (row: ModalRow) => string | null
  onReason: (reason: string | null) => void
}): null {
  const reason = useReason(row)
  useLayoutEffect(() => onReason(reason), [reason, onReason])
  useLayoutEffect(() => () => onReason(null), [onReason])
  return null
}

function withRowReason(props: ModalProps, reason: string | null): ModalProps {
  if (reason === null) return props
  switch (props.kind) {
    case "confirm":
      return { ...props, confirm: { ...props.confirm, disabledReason: reason } }
    case "form":
      return { ...props, submit: { ...props.submit, disabledReason: reason } }
    case "picker":
    case "report":
      return props
  }
}

function footerActions(props: ModalProps): readonly ModalAction[] {
  switch (props.kind) {
    case "confirm":
      return props.alternative ? [props.alternative, props.confirm] : [props.confirm]
    case "form":
      return [props.submit]
    case "report":
      return props.actions ?? []
    case "picker":
      return []
  }
}

// Separate component so layout effects run after popup mount; card and cover
// share the same tree so layout switches preserve body state.
function ModalParts(
  props: ModalProps & {
    phone: boolean
    leave: (reason: ModalCloseReason) => boolean
    /** Non-null while the safe button is "Close while saving". */
    closeWhileSaving: (() => void) | null
    onFocusTarget: (target: () => HTMLElement | null) => void
  },
) {
  const { kind, phone, leave, closeWhileSaving, open, onFocusTarget } = props
  const cover = modalPresentation(kind, phone) === "cover"
  const coarse = useIsCoarsePointer()
  const busy = props.busy === true
  const header = useRef<HTMLDivElement | null>(null)
  const body = useRef<HTMLDivElement | null>(null)
  const searchRef = useRef<HTMLInputElement | null>(null)

  const frame = kind === "confirm" ? null : props
  const back = frame?.back
  const step = frame?.step
  const callerSafeRef = kind === "picker" ? undefined : props.safeRef
  const corner = !cover && (kind === "picker" || (kind === "report" && props.closeAt === "corner"))
  const target = () => {
    const popup = header.current?.closest<HTMLElement>('[data-slot="dialog-content"]')
    if (!popup) return null
    const named = frame?.initialFocus
    return focusTarget({
      kind,
      coarse,
      popup,
      body: body.current,
      named: (typeof named === "function" ? named() : named?.current) ?? null,
      safeButton: popup.querySelector<HTMLElement>("[data-modal-safe]"),
      search: searchRef.current,
      closeControl: popup.querySelector<HTMLElement>("[data-modal-close]"),
    })
  }
  useLayoutEffect(() => {
    onFocusTarget(target)
  })
  const height = frame?.height ?? "content"
  const last = useRef<{ open: boolean; step: string | undefined; height: string } | null>(null)
  const shownHeight = useRef(0)
  useLayoutEffect(() => {
    const was = last.current
    last.current = { open, step, height }
    const popup = header.current?.closest('[data-slot="dialog-content"]')
    if (!open) {
      if (popup instanceof HTMLElement) popup.style.height = ""
      return
    }
    const stepChanged = was !== null && was.open && was.step !== step
    // Hold the card's height across same-height step changes so controls do not
    // jump; also re-place focus on step change or when a child grabbed it on open.
    if (stepChanged && !cover && popup instanceof HTMLElement) {
      if (height !== was.height) popup.style.height = ""
      else if (shownHeight.current > 0) popup.style.height = `${shownHeight.current}px`
    }
    if (!stepChanged && !popup?.contains(document.activeElement)) return
    target()?.focus({ preventScroll: true })
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, step])
  useLayoutEffect(() => {
    const popup = header.current?.closest<HTMLElement>('[data-slot="dialog-content"]')
    if (!popup) return
    if (cover) popup.style.height = ""
    shownHeight.current = cover ? 0 : popup.offsetHeight
  })
  useEffect(() => {
    if (!open || cover) return
    const release = () => {
      const popup = header.current?.closest<HTMLElement>('[data-slot="dialog-content"]')
      if (!popup) return
      popup.style.height = ""
      shownHeight.current = popup.offsetHeight
    }
    window.addEventListener("resize", release)
    return () => window.removeEventListener("resize", release)
  }, [open, cover])

  // Preserve scrollTop across card/cover switches: browser clamp events fire
  // frames later, so ignore scroll updates until the next user input.
  const keptScroll = useRef(0)
  const switching = useRef(false)
  const wasCover = useRef(cover)
  useEffect(() => {
    const scroller = scrollerOf(body.current)
    if (!open || scroller === null) return
    const onScroll = () => {
      if (!switching.current) keptScroll.current = scroller.scrollTop
    }
    const onInput = () => {
      switching.current = false
    }
    const inputs = ["wheel", "touchstart", "pointerdown", "keydown"] as const
    scroller.addEventListener("scroll", onScroll)
    for (const type of inputs) window.addEventListener(type, onInput, true)
    return () => {
      scroller.removeEventListener("scroll", onScroll)
      for (const type of inputs) window.removeEventListener(type, onInput, true)
    }
  }, [open, cover])
  useLayoutEffect(() => {
    if (wasCover.current === cover) return
    wasCover.current = cover
    const scroller = scrollerOf(body.current)
    if (scroller === null) return
    switching.current = true
    scroller.scrollTop = keptScroll.current
  }, [cover])

  // Keep focused inputs visible in a cover: the soft keyboard arrives after
  // focusin and shrinks the popup, so re-reveal on popup resize too.
  useEffect(() => {
    const scroller = body.current
    const popup = header.current?.closest<HTMLElement>('[data-slot="dialog-content"]')
    if (!open || !cover || scroller === null || !popup) return
    const reveal = () => {
      const field = document.activeElement
      if (field instanceof HTMLElement && scroller.contains(field) && isTextEntry(field)) {
        field.scrollIntoView?.({ block: "nearest" })
      }
    }
    scroller.addEventListener("focusin", reveal)
    const shrunk = typeof ResizeObserver === "function" ? new ResizeObserver(reveal) : null
    shrunk?.observe(popup)
    return () => {
      scroller.removeEventListener("focusin", reveal)
      shrunk?.disconnect()
    }
  }, [open, cover])

  // A report's Close is drawn on a card only, since a cover's title row closes
  // it; a form keeps Cancel on both, because Cancel abandons what was typed.
  const safeLabel =
    kind === "confirm"
      ? props.cancelLabel
      : kind === "form"
        ? (props.cancelLabel ?? "Cancel")
        : kind === "report" && !cover && !corner
          ? (props.closeLabel ?? "Close")
          : null
  const safe: SafeButton | null =
    safeLabel === null
      ? null
      : closeWhileSaving !== null
        ? { label: "Close while saving", onSelect: closeWhileSaving, inert: false }
        : { label: safeLabel, onSelect: () => leave("cancel"), inert: busy }

  const actions = footerActions(props)
  const leading = kind === "report" ? actions.filter((a) => a.tone === "destructive") : []
  const hasFooter = kind === "picker" ? props.doors !== undefined : safe !== null || actions.length > 0
  const hasBody = props.children !== undefined && props.children !== null && props.children !== false
  const hasSearch = kind === "picker" && props.search !== undefined
  const steady = kind === "picker" && props.steadyHeight === true
  const fixedHeight = !cover && (frame?.height ?? "content") !== "content"

  const description = props.description ? (
    <DialogDescription className="text-pretty">{props.description}</DialogDescription>
  ) : null
  // On a cover, description scrolls with the body unless pinned above a search
  // field or toolbar.
  const coverAbove = cover && (hasSearch || Boolean(frame?.toolbar))
  const bodyDescription = !cover || coverAbove ? null : kind === "picker" && description ? (
    <div className="px-2 pt-1 pb-2">{description}</div>
  ) : (
    description
  )
  const bodyClass = cn(
    kind === "picker" ? "p-2" : "flex flex-col gap-4",
    kind !== "picker" && (cover ? "p-4" : "px-4 pt-1 pb-6"),
    cover && !hasFooter && COVER_BOTTOM_INSET,
  )
  return (
    <>
      <div
        ref={header}
        data-slot="modal-header"
        data-toast-clear={cover ? "" : undefined}
        className={
          cover
            ? "flex min-h-14 shrink-0 items-center gap-1 border-b py-2 pr-2 pl-4"
            : cn(
                "flex shrink-0 flex-col gap-2 p-4",
                hasSearch ? "pb-0" : kind === "picker" ? "pb-3" : !hasBody && "pb-6",
              )
        }
      >
        {back ? (
          // A cover's icon-only chevron is pulled back to the title row's edge; a
          // card's Back, with words, sits on its own line above the title.
          <div className={cover ? "-ml-2 shrink-0" : "self-start"}>
            {cover ? (
              <ActionButton
                ref={frame?.backRef}
                purpose="quiet"
                size="xl"
                icon={ChevronLeft}
                iconOnly
                disabled={busy || back.disabled === true}
                focusableWhenDisabled
                onClick={back.onSelect}
              >
                {`Back to ${back.label}`}
              </ActionButton>
            ) : (
              <ActionButton
                ref={frame?.backRef}
                purpose={DIALOG_ACTION_PURPOSE}
                icon={ChevronLeft}
                disabled={busy || back.disabled === true}
                focusableWhenDisabled
                onClick={back.onSelect}
              >
                {back.label}
              </ActionButton>
            )}
          </div>
        ) : null}
        <DialogTitle
          className={cn("leading-snug", cover ? "min-w-0 flex-1" : corner && "pr-8")}
        >
          {props.title}
        </DialogTitle>
        {cover || corner ? (
          // The card's 28px box keeps its place in the corner; at phone width
          // and under a coarse pointer its press area reaches 40px around it.
          <div className={cover ? "shrink-0" : "absolute top-2 right-2"}>
            <ActionButton
              purpose="quiet"
              size={cover ? "xl" : "sm"}
              icon={X}
              iconOnly
              touch={cover ? "grow" : "around"}
              disabled={busy}
              focusableWhenDisabled
              data-modal-close=""
              onClick={() => leave("close-control")}
            >
              Close
            </ActionButton>
          </div>
        ) : null}
        {cover ? null : description}
      </div>
      {coverAbove && description ? (
        <div data-toast-clear className="shrink-0 px-4 pt-3">
          {description}
        </div>
      ) : null}
      {hasSearch ? (
        <div
          data-toast-clear={cover ? "" : undefined}
          className={
            cover
              ? cn("shrink-0 border-b px-4 pb-3", description ? "pt-2" : "pt-3")
              : "shrink-0 px-4 pt-4 pb-3"
          }
        >
          <ModalSearchField search={props.search!} inputRef={searchRef} />
        </div>
      ) : null}
      {frame?.toolbar ? (
        <div
          data-slot="modal-toolbar"
          data-toast-clear={cover ? "" : undefined}
          className={cover ? "shrink-0 border-b px-4 py-2" : "shrink-0 px-4 pb-3"}
        >
          {frame.toolbar}
        </div>
      ) : null}
      {!cover && !hasBody ? null : steady ? (
        <ScrollArea className={cover ? "min-h-0 flex-1" : "h-72 min-h-0 shrink border-t"}>
          <div ref={body} data-slot="modal-body" className={bodyClass}>
            {bodyDescription}
            {props.children}
          </div>
        </ScrollArea>
      ) : (
        <div
          ref={body}
          data-slot="modal-body"
          className={cn(
            "min-h-0 overflow-y-auto",
            // `grow` fills a height kept from an earlier step; with none kept
            // there is nothing to grow into.
            cover ? "flex-1 overscroll-contain" : fixedHeight ? "flex-1" : "shrink grow",
            // -mt-1 with the padding's pt-1: room for a focus ring on the
            // body's first control, which the scroller would otherwise cut.
            !cover && kind !== "picker" && "-mt-1",
            bodyClass,
          )}
        >
          {bodyDescription}
          {props.children}
        </div>
      )}
      {kind === "picker" ? (
        props.doors ? (
          <ModalDoors doors={props.doors} phone={phone} cover={cover} />
        ) : null
      ) : (
        <ModalFooter
          stacked={phone}
          cover={cover}
          safe={safe}
          safeRef={callerSafeRef}
          safeEnds={kind === "report"}
          leading={leading}
          formLeading={kind === "form" ? props.footerLeading : undefined}
          formLeadingRef={kind === "form" ? props.footerLeadingRef : undefined}
          actions={actions.filter((a) => !leading.includes(a))}
          busy={busy}
          note={kind === "confirm" ? undefined : props.footerNote}
        />
      )}
    </>
  )
}

function scrollerOf(body: HTMLElement | null): HTMLElement | null {
  if (body === null) return null
  return body.closest<HTMLElement>('[data-slot="scroll-area-viewport"]') ?? body
}

function ModalSearchField({
  search,
  inputRef,
}: {
  search: ModalSearch
  inputRef: Ref<HTMLInputElement>
}): ReactNode {
  return (
    // Plain text on purpose: a search-type input adds a native clear that
    // swallows the first Escape instead of closing the modal.
    <SearchField
      inputRef={inputRef}
      value={search.value}
      onChange={search.onChange}
      label={search.label}
      {...search.fieldProps}
      data-modal-search=""
    />
  )
}
