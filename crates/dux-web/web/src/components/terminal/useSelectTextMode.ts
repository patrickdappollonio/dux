// The touch select-text mode of one terminal part: output held, the terminal
// inert, and the screen laid over it as invisible text for the device's selection.
import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type ClipboardEvent as ReactClipboardEvent,
  type RefObject,
} from "react"
import type { Terminal } from "@xterm/xterm"

import { copyToClipboard } from "@/lib/clipboard"
import { notifyError, notifyInfo, notifySuccess } from "@/lib/notify"
import { rowCells, type Cell, type WrappedRow } from "@/lib/termselect"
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
const NOTHING_SELECTED_NOTICE =
  "Nothing is selected yet, so nothing was copied. Select text on the terminal, then choose Copy."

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
  /** The device has touch, the part is on screen and nothing covers it. */
  offered: boolean
  termRef: RefObject<Terminal | null>
  hostRef: RefObject<HTMLDivElement | null>
  composeInputRef: RefObject<HTMLTextAreaElement | null>
  outputHoldRef: RefObject<OutputHold | null>
}

export function useSelectTextMode({
  id,
  offered,
  termRef,
  hostRef,
  composeInputRef,
  outputHoldRef,
}: SelectTextModePorts) {
  const [selecting, setSelecting] = useState<{
    id: string
    snapshot: SelectSnapshot | null
  } | null>(null)
  // Another tab, a cover or leaving the screen ends the mode for good, so it
  // does not come back on its own when the part is offered again.
  if (selecting !== null && (selecting.id !== id || !offered)) setSelecting(null)
  const active = selecting !== null && selecting.id === id && offered
  const rootRef = useRef<HTMLDivElement | null>(null)

  useEffect(() => {
    if (!active) return
    const hold = outputHoldRef.current
    const term = termRef.current
    const host = hostRef.current
    let ended = false
    const leave = () => {
      ended = true
      setSelecting(null)
    }
    hold?.onEnded((reason) => {
      leave()
      if (reason === "cap") notifyInfo(CAP_NOTICE)
    })
    // xterm parses writes later, so the screen is read once every byte that
    // came before the hold has landed, a reconnect's replay in flight included.
    const readScreen = () => {
      if (ended || !term) return
      const snapshot = host ? readSnapshot(term, host) : null
      if (snapshot === null) leave()
      else setSelecting((now) => (now?.id === id ? { id, snapshot } : now))
    }
    if (hold) hold.hold(readScreen)
    else term?.write("", readScreen)

    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented) return
      // Spent here, so the same press does not also leave theater.
      event.preventDefault()
      leave()
    }
    const onFocusIn = (event: FocusEvent) => {
      if (event.target !== null && event.target === composeInputRef.current) leave()
    }
    const onVisibility = () => {
      if (document.visibilityState === "hidden") leave()
    }
    const width = host?.clientWidth
    const height = host?.clientHeight
    const observer =
      host && typeof ResizeObserver !== "undefined"
        ? new ResizeObserver(() => {
            if (host.clientWidth !== width || host.clientHeight !== height) leave()
          })
        : null
    observer?.observe(host!)
    document.addEventListener("keydown", onKeyDown, true)
    document.addEventListener("focusin", onFocusIn, true)
    document.addEventListener("visibilitychange", onVisibility)
    return () => {
      ended = true
      observer?.disconnect()
      document.removeEventListener("keydown", onKeyDown, true)
      document.removeEventListener("focusin", onFocusIn, true)
      document.removeEventListener("visibilitychange", onVisibility)
      hold?.onEnded(() => {})
      hold?.release()
    }
  }, [active, id, termRef, hostRef, composeInputRef, outputHoldRef])

  const selectedText = useCallback((): string | null => {
    const root = rootRef.current
    const term = termRef.current
    if (!root || !term) return null
    const range = overlaySelectionRange(
      root,
      window.getSelection(),
      Number(root.dataset.viewportY ?? 0),
    )
    return range === null ? null : copyText(bufferRow(term), range)
  }, [termRef])

  const enter = useCallback(() => {
    setSelecting({ id, snapshot: null })
    notifyInfo(SELECT_PAUSED_NOTICE)
  }, [id])

  const done = useCallback(() => setSelecting(null), [])

  const copy = useCallback(() => {
    const text = selectedText()
    if (text === null) {
      notifyInfo(NOTHING_SELECTED_NOTICE)
      return
    }
    setSelecting(null)
    void copyToClipboard(text).then((ok) => {
      if (ok) notifySuccess("Copied the selected text to the clipboard.")
      else {
        notifyError(
          "The browser refused the copy, so nothing was copied. Choose Select text again and use the device's own Copy.",
        )
      }
    })
  }, [selectedText])

  // The device's own Copy gets the text a mouse selection would copy, not the
  // overlay's rows as the DOM lays them out.
  const onCopy = useCallback(
    (event: ReactClipboardEvent<HTMLDivElement>) => {
      const text = selectedText()
      if (text === null) return
      event.clipboardData.setData("text/plain", text)
      event.preventDefault()
    },
    [selectedText],
  )

  return {
    active,
    snapshot: active ? (selecting?.snapshot ?? null) : null,
    rootRef,
    enter,
    copy,
    done,
    onCopy,
  }
}
