// Pure compose-bar send framing and typing-surface resolution; `ComposeBar.tsx`
// owns the input UI and `components/terminal/inputSurface.ts` owns the PTY write.

import { macroPayloadBytes } from "./macros"

const CR = 0x0d

// Stays well under `MAX_WS_MESSAGE_SIZE` in `crates/dux-web/src/server.rs` so
// an oversized paste fails client-side instead of aborting the PTY socket.
export const MAX_COMPOSE_SEND_BYTES = 2 * 1024 * 1024

export function composeSendTooLarge(payloadBytes: number): boolean {
  return payloadBytes > MAX_COMPOSE_SEND_BYTES
}

// How long the caller waits between the body write and the submitting CR write
// of a non-empty send. Must clear a receiving CLI's paste debounce, measured at
// 50ms for Claude Code, or the Enter is merged into the paste as a newline and
// never submits.
export const COMPOSE_SUBMIT_DELAY_MS = 150

/** Returns `[body, submit]` (caller delays `submit` by `COMPOSE_SUBMIT_DELAY_MS`)
 * or `[submit]` immediately when empty; uses keystrokes rather than bracketed paste. */
export function composeSendWrites(text: string): Uint8Array[] {
  const body = macroPayloadBytes(text)
  const submit = new Uint8Array([CR])
  if (body.byteLength === 0) return [submit]
  return [body, submit]
}

/** Splices `text` into `draft` using UTF-16 textarea selection indices,
 * returning the updated draft and caret offset (null endpoints append). */
export function insertIntoComposeDraft(
  draft: string,
  selectionStart: number | null,
  selectionEnd: number | null,
  text: string,
): { next: string; caret: number } {
  let start: number
  let end: number
  if (selectionStart === null || selectionEnd === null) {
    start = draft.length
    end = draft.length
  } else {
    start = Math.min(Math.max(selectionStart, 0), draft.length)
    end = Math.min(Math.max(selectionEnd, 0), draft.length)
    if (start > end) [start, end] = [end, start]
  }
  const next = draft.slice(0, start) + text + draft.slice(end)
  return { next, caret: start + text.length }
}

/** Max visible lines before scrolling, kept small so the PTY stays visible above a soft keyboard. */
export const COMPOSE_MAX_ROWS = 3

/** One measurement of the compose textarea, in CSS pixels. */
export interface ComposeBoxMetrics {
  lineHeight: number
  /** The box's own vertical padding, top plus bottom. */
  padding: number
  /** The box's vertical border, top plus bottom (`offsetHeight - clientHeight`). */
  border: number
  /** The content's laid-out height, which excludes the border. */
  scrollHeight: number
}

/** Returns the `border-box` height capped at `COMPOSE_MAX_ROWS` lines of text;
 * callers keep vertical padding off the scrolling textarea so lines never clip mid-row. */
export function composeBoxHeight(m: ComposeBoxMetrics): {
  height: number
  scrolls: boolean
} {
  const max = Math.ceil(m.lineHeight * COMPOSE_MAX_ROWS) + m.padding + m.border
  const needed = m.scrollHeight + m.border
  return { height: Math.min(needed, max), scrolls: needed > max }
}

/** Mirrors `dux_core::config::ComposeBarMode` (`ui.compose_bar`). */
export type ComposeBarMode = "auto" | "always" | "never"

/** Coerces a wire value, falling back to `"auto"` when absent or unrecognized. */
export function composeBarMode(raw: string | undefined): ComposeBarMode {
  return raw === "always" || raw === "never" || raw === "auto" ? raw : "auto"
}

/** Per-device typing surface persisted in `localStorage` by `lib/typingSurface.ts`. */
export type TypingSurfaceChoice = "compose" | "direct"

/** Default typing surface from pointer capability; overridden by any user choice. */
export function detectedTypingSurface(
  coarsePointer: boolean
): TypingSurfaceChoice {
  return coarsePointer ? "compose" : "direct"
}

/** Resolves the active typing surface: config (`always`/`never`) > per-device `choice` > pointer default. */
export function resolvedTypingSurface(
  mode: ComposeBarMode,
  coarsePointer: boolean,
  choice: TypingSurfaceChoice | null
): TypingSurfaceChoice {
  switch (mode) {
    case "always":
      return "compose"
    case "never":
      return "direct"
    case "auto":
      return choice ?? detectedTypingSurface(coarsePointer)
  }
}

/** Pass pointer capability (`hooks/use-coarse-pointer.ts`), not viewport width. */
export function composeBarShown(
  mode: ComposeBarMode,
  coarsePointer: boolean,
  choice: TypingSurfaceChoice | null
): boolean {
  return resolvedTypingSurface(mode, coarsePointer, choice) === "compose"
}

/** Whether the terminal-key row is eligible (coarse pointers always; fine pointers
 * only with the compose bar). Callers still apply ownership and the hide preference. */
export function terminalKeysApply(
  mode: ComposeBarMode,
  coarsePointer: boolean,
  choice: TypingSurfaceChoice | null
): boolean {
  return coarsePointer || composeBarShown(mode, coarsePointer, choice)
}

export function inputMenuSurfaceSwitchOffered(mode: ComposeBarMode): boolean {
  return mode === "auto"
}

/** Xterm stays unfocused while the compose bar holds input, so it uses a solid
 * block instead of the conventional hollow outline. */
export function inactiveCursorStyle(
  composeBarActive: boolean
): "block" | "outline" {
  return composeBarActive ? "block" : "outline"
}
