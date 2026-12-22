import type { Terminal } from "@xterm/xterm"

import type { PtySocket } from "@/lib/ptySocket"
import { LF } from "@/lib/termkeys"

/** Minimum CSS px movement between mousedown and mouseup to treat a gesture as a drag rather than a click. */
export const DRAG_THRESHOLD_PX = 4

/** xterm `scrollSensitivity` for local scrollback, and the wheel reports or arrow keys one step of a mouse wheel sends a program; matches `MOUSE_WHEEL_LINES` in `crates/dux-tui/src/app/mouse_events.rs`. */
export const WHEEL_SCROLL_SENSITIVITY = 3

/** Replay-wait cover poll interval (ms); polls visible time (`lib/visibleClock.ts`) instead of `setTimeout`. */
export const REPLAY_WAIT_POLL_MS = 1000

/// How long an agent tab's failed socket holds the picture it has before the
/// connection-lost box goes up. A provider that exits takes its socket down at
/// once and its row a moment later, so for that moment the box is up over a
/// pane that is about to be replaced by the tab that took the slot. Measured in
/// the preview container: the promotion reaches the browser about 900ms after
/// the close, so the hold is comfortably longer and still short enough that a
/// real disconnection is reported promptly.
export const HANDOFF_GRACE_MS = 1500

/** Debounce (ms) before sending SIGWINCH to the PTY or flushing a held touch-scroll resize. */
export const RESIZE_SEND_DEBOUNCE_MS = 200

/** Debounce (ms) before a diverged viewer reconnects (`viewerGrid.ts`); exceeds `RESIZE_SEND_DEBOUNCE_MS`. */
export const VIEWER_HEAL_DEBOUNCE_MS = 500

/** Reads `--xterm-scrollbar-width` (CSS px) from `index.css`; falls back to 8 only on `NaN` (0 is valid). */
export function xtermScrollbarWidth(): number {
  const parsed = parseInt(
    getComputedStyle(document.documentElement).getPropertyValue(
      "--xterm-scrollbar-width",
    ),
    10,
  )
  return Number.isNaN(parsed) ? 8 : parsed
}

/** Writes directly to the PTY with scroll-to-bottom and selection clear; callers handle modifier latches. */
export function writeInputWithLandingEffects(
  term: Terminal | null,
  pty: PtySocket | null,
  bytes: Uint8Array,
): void {
  term?.scrollToBottom()
  term?.clearSelection()
  pty?.sendInput(bytes)
}

const LF_BYTES = new TextEncoder().encode(LF)
export function writeSoftNewline(
  term: Terminal | null,
  pty: PtySocket | null,
): void {
  writeInputWithLandingEffects(term, pty, LF_BYTES)
}
