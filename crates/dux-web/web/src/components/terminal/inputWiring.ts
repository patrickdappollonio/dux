import type { Terminal } from "@xterm/xterm"

import { copyTermSelection } from "@/lib/termClipboard"
import {
  applyModifiers,
  classifyClipboardKey,
  copyOnSelectAction,
  forcesTextPaste,
  softNewlineAction,
} from "@/lib/termkeys"
import { isFocusReport } from "@/lib/suppressViewerReports"
import type { PtySocket } from "@/lib/ptySocket"
import { latin1Bytes } from "@/lib/termmouse"

import type { LiveSettings } from "./liveValues"
import type { Disposable, ModifierLatch, OwnershipVerdict } from "./channels"
import { DRAG_THRESHOLD_PX, writeSoftNewline } from "./constants"
import {
  mouseCaptureHintShown,
  raiseMouseCaptureHint,
} from "./pageSessionHints"

type TerminalInputWiringOptions = {
  term: Terminal
  pty: PtySocket
  container: HTMLDivElement
  isMac: boolean
  live: LiveSettings
  mods: ModifierLatch
  ownership: OwnershipVerdict
  pointerTypeRef: { current: string }
  replayInFlight: () => boolean
  focusTypingSurface: () => void
  onClipboardPaste: (event: ClipboardEvent) => void
  armForcedTextPaste: () => void
}

function registerTerminalStreams(
  options: TerminalInputWiringOptions,
): Disposable {
  const encoder = new TextEncoder()
  const dataSub = options.term.onData((input) => {
    if (!options.ownership.read()) return
    if (options.replayInFlight() && isFocusReport(input)) return
    const latch = options.mods.read()
    const modified =
      latch.ctrl || latch.alt ? applyModifiers(input, latch) : input
    if (latch.ctrl || latch.alt) {
      options.mods.write({ ctrl: false, alt: false })
    }
    options.pty.sendInput(encoder.encode(modified))
  })
  const binarySub = options.term.onBinary((input) => {
    if (options.ownership.read()) options.pty.sendInput(latin1Bytes(input))
  })
  return {
    dispose: () => {
      dataSub.dispose()
      binarySub.dispose()
    },
  }
}

function terminalKeyAction(
  event: KeyboardEvent,
  options: TerminalInputWiringOptions,
): boolean {
  const softNewline = softNewlineAction(event, {
    isOwner: options.ownership.read(),
    ctrlLatched: options.mods.read().ctrl,
    altLatched: options.mods.read().alt,
  })
  if (softNewline.handled) {
    event.preventDefault()
    event.stopPropagation()
    if (softNewline.send !== null) {
      if (softNewline.clearLatch) {
        options.mods.write({ ctrl: false, alt: false })
      }
      writeSoftNewline(options.term, options.pty)
    }
    return false
  }
  if (event.type !== "keydown") return true

  const chord = {
    ctrlKey: event.ctrlKey,
    shiftKey: event.shiftKey,
    altKey: event.altKey,
    metaKey: event.metaKey,
    code: event.code,
    keyCode: event.keyCode,
    isMac: options.isMac,
  }
  if (forcesTextPaste(chord)) options.armForcedTextPaste()
  const clipboard = classifyClipboardKey(chord)
  if (clipboard === "passthrough") return true
  if (clipboard === "paste") return false

  void copyTermSelection(options.term, options.focusTypingSurface)
  event.preventDefault()
  return false
}

function registerMouseCopy(
  options: TerminalInputWiringOptions,
): Disposable {
  let mouseDown: { x: number; y: number } | null = null
  const onMouseDown = (event: MouseEvent) => {
    if (event.button === 0) {
      mouseDown = { x: event.clientX, y: event.clientY }
    }
  }
  const onMouseUp = (event: MouseEvent) => {
    const down = mouseDown
    mouseDown = null
    const dragged =
      down !== null &&
      Math.hypot(event.clientX - down.x, event.clientY - down.y) >=
        DRAG_THRESHOLD_PX
    const action = copyOnSelectAction({
      copyOnSelect: options.live.current.copyOnSelect,
      selection: options.term.getSelection(),
      dragged,
      mouseTrackingMode: options.term.modes.mouseTrackingMode,
      hintShown: mouseCaptureHintShown(),
      gesture: "mouse-drag",
      dragSelects: options.live.current.dragSelectsText,
    })
    if (action === "copy") {
      void copyTermSelection(options.term, options.focusTypingSurface)
    } else if (action === "hint") {
      raiseMouseCaptureHint(options.isMac)
    }
  }
  options.container.addEventListener("mousedown", onMouseDown)
  options.container.addEventListener("mouseup", onMouseUp)
  return {
    dispose: () => {
      options.container.removeEventListener("mousedown", onMouseDown)
      options.container.removeEventListener("mouseup", onMouseUp)
    },
  }
}

function registerPasteGuards(
  options: TerminalInputWiringOptions,
): Disposable {
  // xterm puts the selection into its hidden textarea on a context menu; the
  // pane suppresses that menu, so the text is wiped.
  const onContextMenu = () => {
    if (!options.term.textarea) return
    options.term.textarea.value = ""
  }
  const onPaste = (event: ClipboardEvent) => options.onClipboardPaste(event)
  // Hide xterm's helper textarea from touch so long-presses do not hit native
  // text editing, but restore it for mouse so Linux middle-click paste works.
  const onPointerDown = (event: PointerEvent) => {
    const textarea = options.term.textarea
    if (!textarea) return
    textarea.style.pointerEvents = event.pointerType === "touch" ? "none" : ""
  }
  // Stop touch contextmenu in capture phase before xterm sees it: Android fires
  // contextmenu on long-press and xterm would focus its textarea and raise the keyboard.
  const onTouchContextMenu = (event: MouseEvent) => {
    if (options.pointerTypeRef.current !== "touch") return
    event.preventDefault()
    event.stopPropagation()
  }
  // Prevent Android Chrome's native long-press text selection, which cancels
  // the touch before touchend so dux's own selection never copies.
  const onTouchSelectStart = (event: Event) => {
    if (options.pointerTypeRef.current === "touch") event.preventDefault()
  }
  options.container.addEventListener("contextmenu", onTouchContextMenu, true)
  options.container.addEventListener("selectstart", onTouchSelectStart, true)
  options.container.addEventListener("contextmenu", onContextMenu)
  options.container.addEventListener("paste", onPaste, true)
  options.container.addEventListener("pointerdown", onPointerDown, true)
  return {
    dispose: () => {
      options.container.removeEventListener("contextmenu", onTouchContextMenu, true)
      options.container.removeEventListener("selectstart", onTouchSelectStart, true)
      options.container.removeEventListener("contextmenu", onContextMenu)
      options.container.removeEventListener("paste", onPaste, true)
      options.container.removeEventListener("pointerdown", onPointerDown, true)
    },
  }
}

/**
 * Redirects focus from the pane container to the compose box while compose is
 * active, leaving selection, links, and mouse gestures untouched.
 */
export function registerComposeFocusGuard(options: {
  container: HTMLElement
  composeActive: () => boolean
  focusTypingSurface: () => void
}): Disposable {
  let disposed = false
  const onFocusIn = () => {
    if (!options.composeActive()) return
    // Defer by one microtask so xterm's synchronous focus()+select() finishes
    // publishing the Linux X11 PRIMARY selection before focus moves.
    queueMicrotask(() => {
      if (disposed || !options.composeActive()) return
      options.focusTypingSurface()
    })
  }
  options.container.addEventListener("focusin", onFocusIn)
  return {
    dispose: () => {
      disposed = true
      options.container.removeEventListener("focusin", onFocusIn)
    },
  }
}

/**
 * Removes xterm's textarea from tab order while compose is active and returns
 * a restore callback; otherwise Shift-Tab bounces back into the compose box.
 */
export function suspendTerminalTabStop(
  textarea: { tabIndex: number } | null | undefined,
): () => void {
  if (!textarea) return () => {}
  const previous = textarea.tabIndex
  textarea.tabIndex = -1
  return () => {
    textarea.tabIndex = previous
  }
}

export function registerTerminalInputWiring(
  options: TerminalInputWiringOptions,
): Disposable {
  const streams = registerTerminalStreams(options)
  const mouseCopy = registerMouseCopy(options)
  const pasteGuards = registerPasteGuards(options)
  const composeFocus = registerComposeFocusGuard({
    container: options.container,
    composeActive: () => options.live.current.composeActive,
    focusTypingSurface: options.focusTypingSurface,
  })
  // xterm holds one custom key handler and a second registration replaces the
  // first, so the soft newline and the clipboard chords share this one.
  options.term.attachCustomKeyEventHandler((event) =>
    terminalKeyAction(event, options),
  )
  return {
    dispose: () => {
      streams.dispose()
      mouseCopy.dispose()
      pasteGuards.dispose()
      composeFocus.dispose()
    },
  }
}
