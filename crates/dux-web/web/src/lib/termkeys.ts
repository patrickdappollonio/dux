// Pure terminal key-encoding and input-classification helpers (no DOM/React).

export const ESC = "\x1b"

export const TAB = "\x09"

// Sent for Shift-Enter (literal newline, distinct from CR submit); macro
// newlines use Alt+Enter instead (see `macroPayloadBytes` in `macros.ts`).
export const LF = "\x0a"

// Standard caret-notation control bytes for punctuation and space.
const CTRL_PUNCTUATION: Record<string, number> = {
  "@": 0x00,
  "[": 0x1b,
  "\\": 0x1c,
  "]": 0x1d,
  "^": 0x1e,
  _: 0x1f,
  " ": 0x00,
}

// Standard xterm Ctrl-<digit> aliases (0, 1, and 9 have no control mapping).
const CTRL_DIGIT: Record<string, number> = {
  "2": 0x00,
  "3": 0x1b,
  "4": 0x1c,
  "5": 0x1d,
  "6": 0x1e,
  "7": 0x1f,
  "8": 0x7f,
}

/** Returns the terminal control byte for a single character, or `null` if unmapped. */
export function ctrlByte(ch: string): string | null {
  if (ch.length !== 1) return null
  const lower = ch.toLowerCase()
  if (lower >= "a" && lower <= "z") {
    // 'a' (0x61) -> 0x01, ..., 'z' (0x7a) -> 0x1A.
    return String.fromCharCode(lower.charCodeAt(0) - 0x60)
  }
  if (ch in CTRL_PUNCTUATION) {
    return String.fromCharCode(CTRL_PUNCTUATION[ch])
  }
  if (ch in CTRL_DIGIT) {
    return String.fromCharCode(CTRL_DIGIT[ch])
  }
  return null
}

/** Encodes an arrow key as CSI (`ESC [`) or SS3 (`ESC O`) according to the
 * terminal's live `applicationCursorKeys` (DECCKM) mode. */
export function arrowSeq(
  dir: "up" | "down" | "left" | "right",
  applicationCursorKeys: boolean,
): string {
  const final = { up: "A", down: "B", right: "C", left: "D" }[dir]
  return `${ESC}${applicationCursorKeys ? "O" : "["}${final}`
}

/** Encodes Page Up/Down as CSI tilde sequences (unaffected by DECCKM). */
export function pageKeySeq(dir: "up" | "down"): string {
  return `${ESC}[${dir === "up" ? "5" : "6"}~`
}

/** Applies sticky Ctrl/Alt modifiers to a single character; multi-char chunks
 * (paste, IME) pass through untouched, and callers clear latches either way. */
export function applyModifiers(
  data: string,
  mods: { ctrl: boolean; alt: boolean },
): string {
  if (data.length !== 1) return data
  let out = data
  if (mods.ctrl) {
    out = ctrlByte(data) ?? data
  }
  if (mods.alt) {
    out = ESC + out
  }
  return out
}

/** Returns `LF` for a bare Shift-Enter `keydown` (`keyup`/`keypress` also hit
 * xterm's key handler), skipping IME composition (`isComposing` / `keyCode` 229). */
export function softNewline(e: {
  type: string
  key: string
  ctrlKey: boolean
  shiftKey: boolean
  altKey: boolean
  metaKey: boolean
  isComposing: boolean
  keyCode: number
}): string | null {
  if (
    e.type === "keydown" &&
    e.key === "Enter" &&
    e.shiftKey &&
    !e.ctrlKey &&
    !e.altKey &&
    !e.metaKey &&
    !e.isComposing &&
    e.keyCode !== 229
  ) {
    return LF
  }
  return null
}

export interface SoftNewlineAction {
  /** When true, caller cancels the event so xterm does not also emit CR. */
  handled: boolean
  /** Bytes to write to the PTY, or `null` when nothing should be sent (a read-only viewer). */
  send: string | null
  /** Whether consuming this keystroke should clear the one-shot Ctrl/Alt latch. */
  clearLatch: boolean
}

/** Combines `softNewline` with input-ownership gating and one-shot latch clearing. */
export function softNewlineAction(
  e: {
    type: string
    key: string
    ctrlKey: boolean
    shiftKey: boolean
    altKey: boolean
    metaKey: boolean
    isComposing: boolean
    keyCode: number
  },
  ctx: { isOwner: boolean; ctrlLatched: boolean; altLatched: boolean },
): SoftNewlineAction {
  const nl = softNewline(e)
  if (nl === null) return { handled: false, send: null, clearLatch: false }
  return {
    handled: true,
    send: ctx.isOwner ? nl : null,
    clearLatch: ctx.isOwner && (ctx.ctrlLatched || ctx.altLatched),
  }
}

// Standard xterm F1-F12 sequences (SS3 for F1-F4, CSI tilde above); kept in
// step with `KeyCode::F(n)` in `crates/dux-tui/src/key_encode.rs`.
const FKEY_SEQ: Record<string, string> = {
  F1: `${ESC}OP`,
  F2: `${ESC}OQ`,
  F3: `${ESC}OR`,
  F4: `${ESC}OS`,
  F5: `${ESC}[15~`,
  F6: `${ESC}[17~`,
  F7: `${ESC}[18~`,
  F8: `${ESC}[19~`,
  F9: `${ESC}[20~`,
  F10: `${ESC}[21~`,
  F11: `${ESC}[23~`,
  F12: `${ESC}[24~`,
}

/** Bytes forwarded from the compose textarea to the PTY (bare Escape and
 * F1-F12 only); modified keys and IME composition stay browser-side. */
export function composeHardwareKeyForwards(e: {
  type: string
  key: string
  ctrlKey: boolean
  shiftKey: boolean
  altKey: boolean
  metaKey: boolean
  isComposing: boolean
  keyCode: number
}): string | null {
  if (e.type !== "keydown") return null
  if (e.ctrlKey || e.shiftKey || e.altKey || e.metaKey) return null
  if (e.isComposing || e.keyCode === 229) return null
  if (e.key === "Escape") return ESC
  return FKEY_SEQ[e.key] ?? null
}

export type ClipboardKeyAction = "copy" | "paste" | "passthrough"

/** `KeyboardEvent` slice for clipboard classification; omits `key` so non-Latin
 * layouts still match xterm's positional `keyCode` handling (`Ctrl-v` -> `\x16`). */
export interface ClipboardKeyEvent {
  ctrlKey: boolean
  shiftKey: boolean
  altKey: boolean
  metaKey: boolean
  code: string
  keyCode: number
  isMac: boolean
}

function matchesPhysicalKey(
  event: ClipboardKeyEvent,
  code: string,
  keyCode: number,
): boolean {
  return event.code === code || (event.code === "" && event.keyCode === keyCode)
}

function clipboardModifierGate(
  event: ClipboardKeyEvent,
): ClipboardKeyAction | null {
  if (event.metaKey) return "passthrough"
  if (
    event.isMac &&
    event.ctrlKey &&
    !event.shiftKey &&
    !event.altKey
  ) {
    return "passthrough"
  }
  if (event.altKey) return "passthrough"
  return null
}

function controlClipboardAction(
  event: ClipboardKeyEvent,
): ClipboardKeyAction {
  if (!event.ctrlKey) return "passthrough"
  if (matchesPhysicalKey(event, "Insert", 45)) return "copy"
  if (matchesPhysicalKey(event, "KeyV", 86)) return "paste"
  if (event.shiftKey && matchesPhysicalKey(event, "KeyC", 67)) return "copy"
  return "passthrough"
}

/** Classifies a terminal keydown by physical key: `copy` copies selection,
 * `paste` lets native paste flow, `passthrough` leaves the key to xterm/browser. */
export function classifyClipboardKey(ev: ClipboardKeyEvent): ClipboardKeyAction {
  return clipboardModifierGate(ev) ?? controlClipboardAction(ev)
}

/** The modifier a person names for the chords that hold a hatch or force text
 * (link-click forward, paste as text): Command on an Apple platform, Ctrl elsewhere. */
export function primaryModifierLabel(isMac: boolean): string {
  return isMac ? "\u2318 Command" : "Ctrl"
}

/** True for Ctrl/Cmd+Shift+V (bypassing image-wins paste); separate from
 * `classifyClipboardKey` because that passes all `Cmd` chords through first. */
export function forcesTextPaste(ev: ClipboardKeyEvent): boolean {
  if (ev.altKey) return false
  if (!ev.shiftKey) return false
  if (!(ev.ctrlKey || ev.metaKey)) return false
  return ev.code === "KeyV" || (ev.code === "" && ev.keyCode === 86)
}

export type CopyOnSelectAction = "copy" | "hint" | "ignore"

export interface CopyOnSelectContext {
  /** The `ui.copy_on_select` preference (default on). */
  copyOnSelect: boolean
  /** `term.getSelection()` at mouseup. Empty when no local selection was made. */
  selection: string
  /** Whether the pointer actually moved far enough to count as a drag (not a click). */
  dragged: boolean
  /** `term.modes.mouseTrackingMode`; non-`"none"` means the app captured the mouse. */
  mouseTrackingMode: string
  /** Whether the mouse-capture hint has already been shown this session. */
  hintShown: boolean
  /** Required (not defaulted) so callers explicitly opt into the mouse misclick guard. */
  gesture: CopySelectGesture
  /** `ui.drag_selects_text` for a mouse: a plain drag selects under mouse tracking,
   * so a drag that selected nothing was sent to the app on purpose. */
  dragSelects: boolean
}

/** `mouse-drag` applies a 2-char misclick floor; `long-press` allows 1 char. */
export type CopySelectGesture = "mouse-drag" | "long-press"

/** Decides copy-on-select mouseup: `copy`, `hint` (app captured drag, once),
 * or `ignore`; uses a 2-char misclick floor for mouse drags (1 for long-press). */
export function copyOnSelectAction(ctx: CopyOnSelectContext): CopyOnSelectAction {
  if (!ctx.copyOnSelect) return "ignore"
  const floor = ctx.gesture === "long-press" ? 1 : 2
  if (ctx.selection.trim().length > 0 && ctx.selection.length >= floor) return "copy"
  if (ctx.dragSelects) return "ignore"
  if (ctx.dragged && ctx.mouseTrackingMode !== "none" && !ctx.hintShown) return "hint"
  return "ignore"
}

export type LinkActivateAction = "open" | "ignore"

/** `MouseEvent` slice for link click gating; xterm's Linkifier activates on
 * every `mouseup` without checking button or click count. */
export interface LinkActivateEvent {
  /** `MouseEvent.button`: 0 primary, 1 middle, 2 secondary. */
  button: number
  /** `MouseEvent.detail` click count (synthetic/AT events may report 0). */
  detail: number
  /** `MouseEvent.ctrlKey`: the force-forward hatch chord off an Apple platform. */
  ctrlKey: boolean
  /** `MouseEvent.metaKey`: the force-forward hatch chord on an Apple platform. */
  metaKey: boolean
  /** `MouseEvent.shiftKey`: xterm's force-local-selection modifier off a Mac. */
  shiftKey: boolean
  /** `MouseEvent.altKey`: xterm's force-local-selection modifier on a Mac. */
  altKey: boolean
}

export interface LinkActivateContext {
  /** The `capabilities.hyperlinks` preference (default on). */
  hyperlinks: boolean
  /** The URI xterm resolved from the OSC 8 sequence. */
  uri: string
  /** The app in the PTY has mouse reporting on (`mouseTrackingMode !== "none"`). */
  mouseTracking: boolean
  /** Apple platform, which moves the hatch chord from Ctrl to Cmd. */
  isMac: boolean
  /** `ui.drag_selects_text`: the force-selection modifier sends a gesture to the
   * app instead of selecting. */
  dragSelects: boolean
}

/** True when the force-forward link hatch is held (Cmd on macOS, Ctrl elsewhere;
 * note Ctrl rides the +16 SGR bit off-Mac while Meta is not encoded). */
export function linkHatchHeld(ev: LinkActivateEvent, isMac: boolean): boolean {
  return isMac ? ev.metaKey : ev.ctrlKey
}

/** Mirrors xterm's `SelectionService.shouldForceSelection` (Option on macOS
 * with `macOptionClickForcesSelection`, Shift elsewhere; forwards zero bytes). */
export function forceSelectionHeld(ev: LinkActivateEvent, isMac: boolean): boolean {
  return isMac ? ev.altKey : ev.shiftKey
}

const OPENABLE_SCHEME = /^https?:\/\//i

/** Gates hyperlink opens to primary single-clicks on `http(s)` URLs; yields to
 * the forward hatch and force-selection modifiers while mouse tracking is on. */
export function linkActivateAction(
  ev: LinkActivateEvent,
  ctx: LinkActivateContext,
): LinkActivateAction {
  if (!ctx.hyperlinks) return "ignore"
  if (ev.button !== 0) return "ignore"
  if (ev.detail > 1) return "ignore"
  if (ctx.mouseTracking && linkHatchHeld(ev, ctx.isMac)) return "ignore"
  // Linkifier still fires on mouseup after a forced local selection while tracking.
  if (ctx.mouseTracking && !ctx.dragSelects && forceSelectionHeld(ev, ctx.isMac)) {
    return "ignore"
  }
  if (!OPENABLE_SCHEME.test(ctx.uri)) return "ignore"
  return "open"
}

export interface LinkPressContext {
  /** Link URI under the press point, resolved via `primeLinkHover`, or `null`. */
  hoveredUri: string | null
  /** The app in the PTY has mouse reporting on (`mouseTrackingMode !== "none"`). */
  mouseTracking: boolean
  /** The `capabilities.hyperlinks` preference (default on). */
  hyperlinks: boolean
  /** Apple platform, which moves the hatch chord from Ctrl to Cmd. */
  isMac: boolean
  /** `ui.drag_selects_text`: the force-selection modifier no longer selects. */
  dragSelects: boolean
}

export interface LinkPressDecision {
  /** Withhold the press and its release from xterm, so no report reaches the app. */
  suppress: boolean
  /** Press is eligible to open on release (finalized by `linkReleaseOpens`). */
  open: boolean
}

/** Decides at `mousedown` whether to suppress xterm mouse reporting and arm
 * link-open on release (kept separate so multi-click tails suppress without opening). */
export function linkPressAction(
  ev: LinkActivateEvent,
  ctx: LinkPressContext,
): LinkPressDecision {
  const nothing: LinkPressDecision = { suppress: false, open: false }
  // With tracking off, swallowing would break xterm focus and drag-selection.
  if (!ctx.mouseTracking) return nothing
  if (ctx.hoveredUri === null) return nothing
  // Non-primary buttons keep every contextmenu and paste path untouched.
  if (ev.button !== 0) return nothing
  // Forward hatch lets the app handle the click; `linkActivateAction` skips opening.
  if (linkHatchHeld(ev, ctx.isMac)) return nothing
  // Let xterm start local selection (forwards zero bytes; see `forceSelectionHeld`).
  if (!ctx.dragSelects && forceSelectionHeld(ev, ctx.isMac)) return nothing
  // Suppress even when refusing to open so the app does not get an unpaired press.
  const open =
    linkActivateAction(ev, {
      hyperlinks: ctx.hyperlinks,
      uri: ctx.hoveredUri,
      mouseTracking: ctx.mouseTracking,
      isMac: ctx.isMac,
      dragSelects: ctx.dragSelects,
    }) === "open"
  return { suppress: true, open }
}

/** Opens on release only if the pointer stayed within drag threshold or on the pressed link. */
export function linkReleaseOpens(ctx: {
  open: boolean
  withinDragThreshold: boolean
  releaseUri: string | null
  pressedUri: string
}): boolean {
  if (!ctx.open) return false
  if (ctx.withinDragThreshold) return true
  return ctx.releaseUri === ctx.pressedUri
}

/** Where a mouse press in the terminal goes: `leave` it to xterm, `hold` it
 * until the pointer moves far enough to be a drag (dux selects) or is released
 * (the app gets the click), or send it to the `program` at once. */
export type MousePressRoute = "leave" | "hold" | "program"

export interface MousePressContext {
  /** `ui.drag_selects_text` (default on). */
  dragSelects: boolean
  /** The app in the PTY has mouse reporting on (`mouseTrackingMode !== "none"`). */
  mouseTracking: boolean
  /** Apple platform, which moves the force-selection modifier from Shift to Option. */
  isMac: boolean
}

/** Decides at `mousedown` who gets a press while the app tracks the mouse; the
 * force-selection modifier sends the gesture to the app when a plain drag selects. */
export function mousePressRoute(
  ev: LinkActivateEvent,
  ctx: MousePressContext,
): MousePressRoute {
  if (!ctx.dragSelects || !ctx.mouseTracking) return "leave"
  if (ev.button !== 0) return "leave"
  return forceSelectionHeld(ev, ctx.isMac) ? "program" : "hold"
}
