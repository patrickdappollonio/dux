import { useEffect, useMemo, useRef, useState } from "react"
import type { Terminal } from "@xterm/xterm"

import {
  COMPOSE_SUBMIT_DELAY_MS,
  composeSendTooLarge,
  composeSendWrites,
  insertIntoComposeDraft,
} from "@/lib/composebar"
import { notifyError } from "@/lib/notify"
import {
  composeDraft,
  peekComposeDraft,
  setComposeDraft,
  useDux,
} from "@/lib/store"
import { pasteClipboardText, pasteIntoTerm } from "@/lib/termClipboard"
import type { PtySocket } from "@/lib/ptySocket"
import { arrowSeq, ESC, pageKeySeq } from "@/lib/termkeys"
import {
  dispatchMouseReplay,
  rectCenter,
  wheelReplaySteps,
} from "@/lib/termmouse"
import type { ScrollDir } from "@/components/AccessoryBar"

import type { LiveSettings } from "./liveValues"
import type { ModifierLatch, OwnershipVerdict } from "./channels"
import { writeInputWithLandingEffects, writeSoftNewline } from "./constants"

export type TypingSurfaceRefs = {
  live: LiveSettings
  composeInputRef: { current: HTMLTextAreaElement | null }
  termRef: { current: Terminal | null }
}

// Alt-screen apps have no local scrollback, so paging forwards input to the app.
export function forwardPageToApp(
  term: Terminal,
  pty: PtySocket | null,
  up: boolean,
): void {
  if (term.modes.mouseTrackingMode === "none") {
    pty?.sendInput(new TextEncoder().encode(pageKeySeq(up ? "up" : "down")))
    return
  }
  // Replayed as DOM wheel events so xterm encodes the active mouse protocol;
  // the terminal centre supplies coordinates when paging from a button.
  const element = term.element
  if (!element) return
  const lines = Math.max(1, term.rows - 1)
  const { clientX, clientY } = rectCenter(element.getBoundingClientRect())
  dispatchMouseReplay(
    element,
    wheelReplaySteps(up ? -lines : lines),
    clientX,
    clientY,
  )
}

export function focusTypingSurfaceIn(refs: TypingSurfaceRefs): void {
  if (refs.live.current.composeActive && refs.composeInputRef.current) {
    refs.composeInputRef.current.focus()
  } else {
    refs.termRef.current?.focus()
  }
}

// Accessory handlers read this before acting so tapping a key leaves the soft keyboard state unchanged.
export function typingSurfaceHasFocusIn(refs: TypingSurfaceRefs): boolean {
  const active = document.activeElement
  if (active === null) return false
  if (refs.live.current.composeActive && refs.composeInputRef.current !== null) {
    return active === refs.composeInputRef.current
  }
  return active === (refs.termRef.current?.textarea ?? null)
}

// Gates automatic focus moves (which raise the soft keyboard); user taps bypass this.
export function typingFocusAllowed(ctx: {
  isOwner: boolean
  ownershipConfirmed: boolean
  replayApplied: boolean
  composing: boolean
}): boolean {
  if (!ctx.isOwner) return false
  if (!ctx.ownershipConfirmed) return false
  if (!ctx.replayApplied) return false
  return !ctx.composing
}

// Open dialogs and menus set aria-hidden without inert, so scripts can still
// focus behind them; treat both as hiding the element.
export function hiddenUnderModal(el: Element | null): boolean {
  return el?.closest('[aria-hidden="true"], [inert]') != null
}

// Automatic focus fires once per attach key so reconnects do not re-raise the
// soft keyboard; losing ownership resets the memory, while a blocked move keeps it.
export function nextTypingFocus(ctx: {
  allowed: boolean
  isOwner: boolean
  attach: string
  focusedFor: string | null
}): { focus: boolean; focusedFor: string | null } {
  if (!ctx.allowed) {
    return { focus: false, focusedFor: ctx.isOwner ? ctx.focusedFor : null }
  }
  if (ctx.focusedFor === ctx.attach) {
    return { focus: false, focusedFor: ctx.focusedFor }
  }
  return { focus: true, focusedFor: ctx.attach }
}

export type InputSurfaceDeps = TypingSurfaceRefs & {
  ptyRef: { current: PtySocket | null }
  ownership: OwnershipVerdict
  // True while reconnecting after driving this PTY, so refused sends report
  // disconnection instead of another driver.
  awaitingServer: boolean
  // Agent tab id or terminal id used to key the compose draft in the store.
  targetId: string
}

export type InputSurface = {
  ctrl: boolean
  alt: boolean
  mods: ModifierLatch
  composeText: string
  setComposeText: (value: string) => void
  focusTypingSurface: () => void
  typingSurfaceHasFocus: () => boolean
  insertComposeText: (text: string) => void
  sendCompose: (text: string) => boolean
  sendSeq: (seq: string) => void
  onArrow: (dir: "up" | "down" | "left" | "right") => void
  sendNewline: () => void
  toggleCtrl: () => void
  toggleAlt: () => void
  onScroll: (dir: ScrollDir) => void
  onRightClickPaste: () => void
}

export function useInputSurface(deps: InputSurfaceDeps): InputSurface {
  const { live, composeInputRef, termRef, ptyRef, ownership, awaitingServer, targetId } = deps
  const refs: TypingSurfaceRefs = { live, composeInputRef, termRef }
  const focusTypingSurface = () => focusTypingSurfaceIn(refs)
  const typingSurfaceHasFocus = () => typingSurfaceHasFocusIn(refs)

  // State drives the highlight; the ref mirrors it for long-lived input
  // closures that would otherwise capture stale modifier flags.
  const [ctrl, setCtrl] = useState(false)
  const [alt, setAlt] = useState(false)
  const modsRef = useRef({ ctrl: false, alt: false })
  const mods = useMemo<ModifierLatch>(
    () => ({
      read: () => modsRef.current,
      write: (next) => {
        modsRef.current = next
        setCtrl(next.ctrl)
        setAlt(next.alt)
      },
    }),
    [],
  )

  const composeText = composeDraft(useDux(), targetId)
  const setComposeText = (value: string) => setComposeDraft(targetId, value)
  // Target caret offset after a programmatic draft splice; controlled textarea
  // updates otherwise move the caret to the end.
  const pendingComposeCaretRef = useRef<number | null>(null)
  useEffect(() => {
    const caret = pendingComposeCaretRef.current
    if (caret === null) return
    pendingComposeCaretRef.current = null
    composeInputRef.current?.setSelectionRange(caret, caret)
  }, [composeText, composeInputRef])

  function onRightClickPaste() {
    if (!ownership.read()) return
    if (live.current.composeActive && composeInputRef.current !== null) {
      void pasteClipboardText(insertComposeText, focusTypingSurface)
      return
    }
    const term = termRef.current
    if (term) void pasteIntoTerm(term, focusTypingSurface)
  }

  function insertComposeText(text: string) {
    const el = composeInputRef.current
    const selectionStart = el === null ? null : el.selectionStart
    const selectionEnd = el === null ? null : el.selectionEnd
    const { next, caret } = insertIntoComposeDraft(
      // Read live from the store: upload sinks close over this callback across keystrokes.
      peekComposeDraft(targetId),
      selectionStart,
      selectionEnd,
      text,
    )
    pendingComposeCaretRef.current = caret
    setComposeText(next)
    focusTypingSurface()
  }

  const encoder = new TextEncoder()

  // The compose bar's Send. `composeSendWrites` holds the plan: the macro
  // keystroke convention as the body write, and the submitting bare CR as a
  // separate write delivered `COMPOSE_SUBMIT_DELAY_MS` later, deliberately not
  // bracketed paste, because a receiving CLI's stdin debounce would swallow a
  // same-window CR into the paste as a newline. An empty buffer sends one bare CR.
  //
  // Returns whether the send happened; the bar clears its buffer only on true.
  // A composed message can be minutes of typing, so every refusal keeps the
  // buffer and toasts the reason: not the owner, socket not open, or over
  // `MAX_COMPOSE_SEND_BYTES` (an oversized frame aborts the whole socket).
  //
  // It does not consume the one-shot Ctrl/Alt latches: a latch arms the next
  // direct key, and a composed message is not a key.
  //
  // The refusals share the fixed `compose-send` id, so one press repeated
  // against a dead socket raises one toast and a changed reason replaces the
  // old one. The cost, accepted: each attempt restarts the error's countdown.
  function sendCompose(text: string): boolean {
    if (!ownership.read() && !awaitingServer) {
      notifyError("Another device is driving this terminal. Take over to send.", {
        id: "compose-send",
      })
      return false
    }
    if (!ownership.read() || !(ptyRef.current?.isOpen ?? false)) {
      notifyError("Not connected right now. Your message was kept.", {
        id: "compose-send",
      })
      return false
    }
    const writes = composeSendWrites(text)
    const totalBytes = writes.reduce((n, w) => n + w.byteLength, 0)
    if (composeSendTooLarge(totalBytes)) {
      notifyError("Message too large to send. Trim it down and try again.", {
        id: "compose-send",
      })
      return false
    }
    writeInputWithLandingEffects(termRef.current, ptyRef.current, writes[0])
    // Skip the delayed CR if the socket reconnected in place (openSerial changed):
    // the body may have been lost and a lone Enter would submit unrelated input.
    if (writes.length > 1) {
      const pty = ptyRef.current
      const connection = pty?.openSerial
      const rest = writes.slice(1)
      setTimeout(() => {
        if (pty === null || ptyRef.current !== pty || !pty.isOpen) return
        if (pty.openSerial !== connection) return
        for (const w of rest) pty.sendInput(w)
      }, COMPOSE_SUBMIT_DELAY_MS)
    }
    return true
  }

  function sendSeq(seq: string) {
    if (!ownership.read()) return
    const keepFocus = typingSurfaceHasFocus()
    const latch = mods.read()
    const out = latch.alt ? ESC + seq : seq
    if (latch.ctrl || latch.alt) {
      mods.write({ ctrl: false, alt: false })
    }
    ptyRef.current?.sendInput(encoder.encode(out))
    if (keepFocus) focusTypingSurface()
  }

  function onArrow(dir: "up" | "down" | "left" | "right") {
    const app = termRef.current?.modes.applicationCursorKeysMode ?? false
    sendSeq(arrowSeq(dir, app))
  }

  function sendNewline() {
    if (!ownership.read()) return
    const keepFocus = typingSurfaceHasFocus()
    if (mods.read().ctrl || mods.read().alt) {
      mods.write({ ctrl: false, alt: false })
    }
    writeSoftNewline(termRef.current, ptyRef.current)
    if (keepFocus) focusTypingSurface()
  }

  function toggleCtrl() {
    const keepFocus = typingSurfaceHasFocus()
    mods.write({ ctrl: !mods.read().ctrl, alt: mods.read().alt })
    if (keepFocus) focusTypingSurface()
  }

  function toggleAlt() {
    const keepFocus = typingSurfaceHasFocus()
    mods.write({ ctrl: mods.read().ctrl, alt: !mods.read().alt })
    if (keepFocus) focusTypingSurface()
  }

  function onScroll(dir: ScrollDir) {
    const term = termRef.current
    if (!term) return
    const up = dir === "pageUp"
    const altScreen = term.buffer.active.type !== "normal"
    if (altScreen && ownership.read()) {
      forwardPageToApp(term, ptyRef.current, up)
    } else {
      term.scrollPages(up ? -1 : 1)
    }
    // Dismiss the soft keyboard on touch devices (on iOS the textarea stays
    // focused after swipe-down) without taking focus from desktop mouse users.
    if (navigator.maxTouchPoints > 0) {
      term.textarea?.blur()
      composeInputRef.current?.blur()
    }
  }

  return {
    ctrl,
    alt,
    mods,
    composeText,
    setComposeText,
    focusTypingSurface,
    typingSurfaceHasFocus,
    insertComposeText,
    sendCompose,
    sendSeq,
    onArrow,
    sendNewline,
    toggleCtrl,
    toggleAlt,
    onScroll,
    onRightClickPaste,
  }
}
