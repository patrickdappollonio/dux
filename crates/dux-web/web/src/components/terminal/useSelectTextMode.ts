// The select-text mode of one terminal part: output held, the terminal inert,
// and the screen laid over it as invisible text for the browser's own selection.
import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type ClipboardEvent as ReactClipboardEvent,
  type DragEvent as ReactDragEvent,
  type MouseEvent as ReactMouseEvent,
  type RefObject,
} from "react"
import type { Terminal } from "@xterm/xterm"

import { useIsCoarsePointer } from "@/hooks/use-coarse-pointer"
import { copyToClipboard } from "@/lib/clipboard"
import { holdFlapShown, readFlapHidden, subscribeFlapHidden } from "@/lib/flapHidden"
import { notifyError, notifyInfo, notifySuccess } from "@/lib/notify"
import { POPUP_LAYER } from "@/lib/pageControl"
import { isApplePlatform } from "@/lib/platform"
import { currentShellLayout } from "@/lib/shellLayout"
import { getSnapshot } from "@/lib/store"
import { classifyClipboardKey } from "@/lib/termkeys"
import { rowCells, type Cell, type WrappedRow } from "@/lib/termselect"
import { isTypingSurfaceElement } from "@/lib/theater"
import {
  cellPitch,
  cellRange,
  copyText,
  itemColumn,
  screenModel,
  type CellRange,
  type OverlayItem,
  type OverlayRow,
  type Pitch,
} from "@/lib/termSelectOverlay"

import type { OutputHold } from "./attachReplay"

/** The screen as it stood when the mode began, and where it is drawn. */
export interface SelectSnapshot {
  rows: OverlayRow[]
  pitch: Pitch
  /** The screen element's box, relative to the host's parent. */
  box: { left: number; top: number; width: number; height: number }
  viewportY: number
  fontFamily: string
  fontSize: number
}

export const SELECT_PAUSED_NOTICE =
  "Output is paused while you select text, and catches up as soon as you are done."
const CAP_NOTICE =
  "So much output arrived while you were selecting text that the terminal caught up and the selection ended. Choose Select text again to keep selecting."
const NOT_STARTED_NOTICE =
  "Select text could not start, because this terminal's screen could not be read yet, so the terminal works as before. Choose Select text again in a moment."
const COVERED_NOTICE =
  "Select text could not start, because the terminal was covered, taken over by another device or moved off the screen before its screen was read, so the terminal works as before. Choose Select text again once the terminal is back and offers it."
const NOTHING_SELECTED_NOTICE =
  "Nothing is selected yet, so nothing was copied. Select text on the terminal, then choose Copy."
const COPIED_NOTICE = "Copied the selected text to the clipboard."

/** How long after the mode starts a change of the pane's size counts as the
 * page settling (a keyboard going away, a menu closing), not as a resize. */
export const SELECT_SETTLE_MS = 1000

/** How long the mode waits for the screen to be read before it gives up. */
export const SELECT_START_MS = 3000

/** Whether the phone's flap is where this page shows Copy and Done: the phone
 * layout out of theater, where the pill shows them instead. */
function flapHoldsControls(): boolean {
  return currentShellLayout() === "phone" && !getSnapshot().theater
}

/** Whether a key press is the mode's to take: no open popup, text field or
 * composition wants it. */
function keyIsTheModes(event: KeyboardEvent): boolean {
  if (event.defaultPrevented) return false
  if (event.isComposing || event.keyCode === 229) return false
  const target = event.target as { tagName?: string; isContentEditable?: boolean } | null
  if (isTypingSurfaceElement(target)) return false
  return document.querySelector(POPUP_LAYER) === null
}

/** Whether a key press is a chord the terminal copies its selection on. */
function isCopyChord(event: KeyboardEvent): boolean {
  return (
    classifyClipboardKey({
      ctrlKey: event.ctrlKey,
      shiftKey: event.shiftKey,
      altKey: event.altKey,
      metaKey: event.metaKey,
      code: event.code,
      keyCode: event.keyCode,
      isMac: isApplePlatform(),
    }) === "copy"
  )
}

function readSnapshot(term: Terminal, host: HTMLElement): SelectSnapshot | null {
  const screen = term.element?.querySelector(".xterm-screen")
  const parent = host.parentElement
  if (!screen || !parent) return null
  const at = screen.getBoundingClientRect()
  const origin = parent.getBoundingClientRect()
  return {
    rows: screenModel(term.buffer.active, term.rows),
    pitch: cellPitch(at, { cols: term.cols, rows: term.rows }),
    box: {
      left: at.left - origin.left,
      top: at.top - origin.top,
      width: at.width,
      height: at.height,
    },
    viewportY: term.buffer.active.viewportY,
    fontFamily: String(term.options.fontFamily ?? ""),
    fontSize: Number(term.options.fontSize ?? 14),
  }
}

/** A row of the overlay read back from its items' data attributes, which hold
 * the model the row was drawn from (a rebuilt row's single items included). */
function rowOfElement(rowEl: Element): OverlayRow {
  const items = Array.from(rowEl.children).map(
    (el): OverlayItem => ({
      kind: (el as HTMLElement).dataset.kind === "run" ? "run" : "glyph",
      col: Number((el as HTMLElement).dataset.col),
      cells: Number((el as HTMLElement).dataset.cells),
      text: el.textContent ?? "",
    }),
  )
  return { items, continues: false }
}

/** The viewport cell boundary a DOM selection end stands at, or null outside the overlay. */
function boundaryCell(root: HTMLElement, node: Node, offset: number): Cell | null {
  if (!root.contains(node)) return null
  const rowsEls = root.children
  if (node === root) {
    if (offset < rowsEls.length) return { row: offset, col: 0 }
    const last = rowsEls[rowsEls.length - 1]
    if (!last) return null
    const row = rowOfElement(last)
    return { row: rowsEls.length - 1, col: itemColumn(row, row.items.length, 0) }
  }
  const el = node instanceof Element ? node : node.parentElement
  if (!el) return null
  if (el instanceof HTMLElement && el.dataset.row !== undefined) {
    return { row: Number(el.dataset.row), col: itemColumn(rowOfElement(el), offset, 0) }
  }
  const item = el.closest<HTMLElement>("[data-kind]")
  const rowEl = item?.parentElement
  if (!item || !rowEl || rowEl.dataset.row === undefined) return null
  const index = Array.prototype.indexOf.call(rowEl.children, item)
  const textOffset =
    node === item ? (offset > 0 ? (item.textContent ?? "").length : 0) : offset
  return {
    row: Number(rowEl.dataset.row),
    col: itemColumn(rowOfElement(rowEl), index, textOffset),
  }
}

/** The buffer cells a DOM selection covers in the overlay, or null when it covers none. */
export function overlaySelectionRange(
  root: HTMLElement,
  selection: Selection | null,
  viewportY: number,
): CellRange | null {
  if (!selection || selection.rangeCount === 0 || selection.isCollapsed) return null
  const range = selection.getRangeAt(0)
  if (!range.intersectsNode(root)) return null
  const start =
    boundaryCell(root, range.startContainer, range.startOffset) ??
    boundaryCell(root, root, 0)
  const end =
    boundaryCell(root, range.endContainer, range.endOffset) ??
    boundaryCell(root, root, root.children.length)
  if (!start || !end) return null
  const cells = cellRange(start, end, viewportY)
  if (cells.startRow === cells.endRow && cells.startCol === cells.endCol) return null
  return cells
}

function bufferRow(term: Terminal) {
  return (row: number): WrappedRow | undefined => {
    const line = term.buffer.active.getLine(row)
    return line ? { cells: rowCells(line), isWrapped: line.isWrapped } : undefined
  }
}

export interface SelectTextModePorts {
  id: string
  /** The part is on screen and nothing covers it. */
  offered: boolean
  termRef: RefObject<Terminal | null>
  hostRef: RefObject<HTMLDivElement | null>
  outputHoldRef: RefObject<OutputHold | null>
  /** The pane's input rows (the terminal key row and the message box), whose
   * own press handlers leave the mode; null while the pane shows none. */
  inputRows?: () => HTMLElement | null
  /** Puts focus on the pane's typing surface once the person leaves the mode
   * (Escape, Done, Copy); absent where focus stays where it is. */
  returnFocus?: () => void
}

/** One part of a stack of terminals shown together. */
const STACK_PART = "[data-stack-part]"

/** A popup's backdrop on its way out, which still takes presses while it fades. */
const CLOSING_BACKDROP = '[data-slot$="-backdrop"][data-closed]'

/** The element of `rows` a press that a closing popup's backdrop took lies
 * over, or null when the backdrop did not take it or it lies elsewhere. */
function pressSwallowedOver(event: PointerEvent, rows: HTMLElement | null): Element | null {
  const backdrop = event.target
  if (!rows || !(backdrop instanceof Element) || !backdrop.matches(CLOSING_BACKDROP)) return null
  const under = document
    .elementsFromPoint(event.clientX, event.clientY)
    .find((el) => el !== backdrop && !el.contains(backdrop))
  return under !== undefined && rows.contains(under) ? under : null
}

/** Hands a press the backdrop took to the element it lay over, whose own
 * handler leaves the mode and sends a key or focuses the message box. */
function pressThrough(event: PointerEvent, under: Element) {
  // The backdrop's own default would move focus off the message box again.
  event.preventDefault()
  under.dispatchEvent(new PointerEvent("pointerdown", event))
  // A press straight on a text field focuses it by default, which a
  // dispatched press does not do.
  if (isTypingSurfaceElement(under) && under instanceof HTMLElement) under.focus()
}

export function useSelectTextMode({
  id,
  offered,
  termRef,
  hostRef,
  outputHoldRef,
  inputRows,
  returnFocus,
}: SelectTextModePorts) {
  const [selecting, setSelecting] = useState<{
    id: string
    snapshot: SelectSnapshot | null
  } | null>(null)
  // Entering cut short before the screen was read, by a cover, a take-over or
  // the part leaving the screen, counted so an effect can say so.
  const [cutShort, setCutShort] = useState(0)
  // Another tab, a cover or leaving the screen ends the mode for good, so it
  // does not come back on its own when the part is offered again.
  if (selecting !== null && (selecting.id !== id || !offered)) {
    if (selecting.id === id && selecting.snapshot === null) setCutShort((n) => n + 1)
    setSelecting(null)
  }
  const active = selecting !== null && selecting.id === id && offered
  const rootRef = useRef<HTMLDivElement | null>(null)
  // Keeps a folded flap shown while the mode is on, without touching the saved choice.
  const flapHoldRef = useRef<(() => void) | null>(null)
  // What was selected when the press on Copy began.
  const pressedRef = useRef<string | null>(null)
  // Whether the mode is ending because the person left it, which hands focus back.
  const refocusRef = useRef(false)
  // A device with touch confirms a copy from its own Copy itself.
  const confirmsOwnCopy = !useIsCoarsePointer()

  useEffect(() => {
    if (selecting === null) {
      flapHoldRef.current?.()
      flapHoldRef.current = null
    }
  }, [selecting])
  useEffect(() => () => flapHoldRef.current?.(), [])

  // An effect, so the terminal is no longer inert when it takes focus.
  useEffect(() => {
    if (selecting !== null || !refocusRef.current) return
    refocusRef.current = false
    returnFocus?.()
  }, [selecting, returnFocus])

  useEffect(() => {
    if (cutShort > 0) notifyError(COVERED_NOTICE)
  }, [cutShort])

  const selectedText = useCallback((): string | null => {
    const root = rootRef.current
    const term = termRef.current
    if (!root || !term) return null
    const range = overlaySelectionRange(
      root,
      window.getSelection(),
      Number(root.dataset.viewportY ?? 0),
    )
    if (range === null) return null
    // A selection that only crosses where a wrapped row meets its continuation
    // covers no text, so it is nothing selected.
    return copyText(bufferRow(term), range) || null
  }, [termRef])

  // Copies the selection for a copy chord, and the mode stays on, as it does
  // after the browser's own Copy.
  const copyStaying = useCallback(() => {
    const text = selectedText()
    if (text === null) {
      notifyInfo(NOTHING_SELECTED_NOTICE)
      return
    }
    void copyToClipboard(text).then((ok) => {
      if (ok) notifySuccess(COPIED_NOTICE)
      else {
        notifyError(
          "The browser refused the copy, so nothing was copied. Use the browser's own Copy on the selection instead.",
        )
      }
    })
  }, [selectedText])

  useEffect(() => {
    if (!active) return
    const hold = outputHoldRef.current
    const term = termRef.current
    const host = hostRef.current
    let ended = false
    let read = false
    const leave = () => {
      ended = true
      setSelecting(null)
    }
    const fail = () => {
      leave()
      notifyError(NOT_STARTED_NOTICE)
    }
    if (!hold || !term || !host) {
      fail()
      return
    }
    hold.onEnded((reason) => {
      if (reason === "cap") {
        leave()
        notifyInfo(CAP_NOTICE)
        return
      }
      // A connection that opened again before the screen was read cut entering short.
      if (read) leave()
      else fail()
    })
    // xterm parses writes later, so the screen is read once every byte that
    // came before the hold has landed, a reconnect's replay in flight included.
    // A screen still unread by then would leave the terminal inert with nothing over it.
    const giveUp = setTimeout(fail, SELECT_START_MS)
    hold.hold(() => {
      if (ended) return
      clearTimeout(giveUp)
      const snapshot = readSnapshot(term, host)
      if (snapshot === null) {
        fail()
        return
      }
      read = true
      setSelecting((now) => (now?.id === id ? { id, snapshot } : now))
      notifyInfo(SELECT_PAUSED_NOTICE)
    })

    // Whether a Tab went down and has not come up, so a focus move now is the keyboard's.
    let tabbing = false
    const onKeyDown = (event: KeyboardEvent) => {
      tabbing = event.key === "Tab"
      if (!keyIsTheModes(event)) return
      // The terminal that classifies these chords is inert, and the browser
      // would act on one itself (Ctrl+Shift+c opens its developer tools).
      if (isCopyChord(event)) {
        event.preventDefault()
        copyStaying()
        return
      }
      if (event.key !== "Escape") return
      // Spent here, so the same press does not also leave theater.
      event.preventDefault()
      refocusRef.current = true
      leave()
    }
    const onVisibility = () => {
      if (document.visibilityState === "hidden") leave()
    }
    // A size change soon after the start is the page settling: it moves the
    // size a later change is measured against. Output and the grid are held,
    // so the overlay still lies on the cells it was drawn for.
    const started = performance.now()
    let width = host.clientWidth
    let height = host.clientHeight
    const observer =
      typeof ResizeObserver !== "undefined"
        ? new ResizeObserver(() => {
            if (host.clientWidth === width && host.clientHeight === height) return
            if (performance.now() - started >= SELECT_SETTLE_MS) {
              leave()
              return
            }
            width = host.clientWidth
            height = host.clientHeight
          })
        : null
    observer?.observe(host)
    // A flap folded for any reason, another tab's press included, would hide
    // Copy and Done, so it leaves the mode instead.
    const stopFlapWatch = subscribeFlapHidden((folds) => {
      if (folds && flapHoldsControls()) leave()
    })
    // The menu that turned the mode on fades out over a backdrop that takes
    // presses meant for the input rows under it, so the press is handed on
    // here. Once faded, the menu gives focus back to its own trigger unless
    // focus has moved meanwhile.
    const onPointerDown = (event: PointerEvent) => {
      const under = pressSwallowedOver(event, inputRows?.() ?? null)
      if (under === null) return
      pressThrough(event, under)
      leave()
    }
    // The keyboard moving into another part of the stack, by Tab for one, ends
    // the mode as a press there does: keys typed there are that part's.
    const part = host.closest(STACK_PART)
    // Tab into the pane's own text field (the message box) does the same,
    // since a press there ends the mode; any other field is not the mode's.
    const onFocusIn = (event: FocusEvent) => {
      const target = event.target instanceof Element ? event.target : null
      const into = target?.closest(STACK_PART) ?? null
      if (into !== null && into !== part) leave()
      else if (tabbing && isTypingSurfaceElement(target) && inputRows?.()?.contains(target)) leave()
    }
    const onKeyUp = () => {
      tabbing = false
    }
    document.addEventListener("keydown", onKeyDown, true)
    document.addEventListener("visibilitychange", onVisibility)
    document.addEventListener("pointerdown", onPointerDown, true)
    document.addEventListener("focusin", onFocusIn, true)
    document.addEventListener("keyup", onKeyUp, true)
    return () => {
      ended = true
      clearTimeout(giveUp)
      observer?.disconnect()
      stopFlapWatch()
      document.removeEventListener("keydown", onKeyDown, true)
      document.removeEventListener("visibilitychange", onVisibility)
      document.removeEventListener("pointerdown", onPointerDown, true)
      document.removeEventListener("focusin", onFocusIn, true)
      document.removeEventListener("keyup", onKeyUp, true)
      hold.onEnded(() => {})
      hold.release()
    }
  }, [active, id, termRef, hostRef, outputHoldRef, inputRows, copyStaying])

  const enter = useCallback(() => {
    pressedRef.current = null
    refocusRef.current = false
    // A folded flap would hide Copy and Done, so it is shown for as long as the mode lasts.
    flapHoldRef.current?.()
    flapHoldRef.current =
      readFlapHidden() && flapHoldsControls() ? holdFlapShown() : null
    setSelecting({ id, snapshot: null })
  }, [id])

  const done = useCallback(() => {
    refocusRef.current = true
    setSelecting(null)
  }, [])

  // Leaves for input that goes on to the program, whose own surface keeps focus.
  const stop = useCallback(() => {
    refocusRef.current = false
    setSelecting(null)
  }, [])

  const pressCopy = useCallback(() => {
    pressedRef.current = selectedText()
  }, [selectedText])

  const copy = useCallback((pressed: boolean) => {
    const text = (pressed ? pressedRef.current : null) ?? selectedText()
    pressedRef.current = null
    if (text === null) {
      notifyInfo(NOTHING_SELECTED_NOTICE)
      return
    }
    refocusRef.current = true
    setSelecting(null)
    void copyToClipboard(text).then((ok) => {
      if (ok) notifySuccess(COPIED_NOTICE)
      else {
        notifyError(
          "The browser refused the copy, so nothing was copied. Choose Select text again and use the device's own Copy.",
        )
      }
    })
  }, [selectedText])

  // The browser's own Copy gets the text the terminal's own selection would
  // copy, not the overlay's rows as the DOM lays them out.
  const onCopy = useCallback(
    (event: ReactClipboardEvent<HTMLDivElement>) => {
      const text = selectedText()
      if (text === null) return
      event.clipboardData.setData("text/plain", text)
      event.preventDefault()
      if (confirmsOwnCopy) notifySuccess(COPIED_NOTICE)
    },
    [selectedText, confirmsOwnCopy],
  )

  // Text dragged out of the selection carries the same text as a copy, and
  // only that: the rich text the browser filled in holds the overlay's rows.
  const onDragStart = useCallback(
    (event: ReactDragEvent<HTMLDivElement>) => {
      const text = selectedText()
      if (text === null) return
      event.dataTransfer.clearData()
      event.dataTransfer.setData("text/plain", text)
    },
    [selectedText],
  )

  // A triple-click selects the whole line, across every row it wraps onto, as
  // the terminal's own does; the browser's would stop at the row pressed.
  const rows = selecting?.snapshot?.rows
  const onMouseDown = useCallback(
    (event: ReactMouseEvent<HTMLDivElement>) => {
      const root = rootRef.current
      const pressed = (event.target as Element).closest?.("[data-row]")
      if (event.detail < 3 || !root || !rows || !(pressed instanceof HTMLElement)) return
      let first = Number(pressed.dataset.row)
      let last = first
      while (first > 0 && rows[first - 1]?.continues) first--
      while (rows[last]?.continues && last + 1 < root.children.length) last++
      const firstEl = root.children[first]
      const lastEl = root.children[last]
      if (!firstEl || !lastEl) return
      event.preventDefault()
      const range = document.createRange()
      range.setStart(firstEl, 0)
      range.setEnd(lastEl, lastEl.children.length)
      const selection = window.getSelection()
      selection?.removeAllRanges()
      selection?.addRange(range)
    },
    [rows],
  )

  return {
    active,
    snapshot: active ? (selecting?.snapshot ?? null) : null,
    rootRef,
    enter,
    pressCopy,
    copy,
    done,
    stop,
    onCopy,
    onDragStart,
    onMouseDown,
  }
}
