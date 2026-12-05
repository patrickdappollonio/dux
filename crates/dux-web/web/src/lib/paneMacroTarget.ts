import { createKeyedRegistry } from "./keyedRegistry"

// Per-pty registry telling external macro controls where to send or insert a chosen macro.

export interface ComposeInsertSink {
  /** Inserts raw text at the caret; newlines stay verbatim until Send transforms them. */
  insert: (text: string) => void
  /** Compose textarea to focus after inserting a macro. */
  target: () => HTMLElement | null
}

export interface PaneMacroTarget {
  /** True while the take-over card covers this pane, disabling macro controls. */
  takeoverCard: boolean
  /** Writes raw bytes to this pane's socket, or `null` when not input owner so macros never
   * claim an unowned PTY; returns false when dropped during reconnect. */
  send: ((bytes: Uint8Array) => boolean) | null
  /** Active compose draft sink, or `null` when typing directly into the terminal. */
  compose: ComposeInsertSink | null
  /** Active typing element (compose box or terminal) to focus after pasting a macro. */
  typingSurface: () => HTMLElement | null
}

const targets = createKeyedRegistry<PaneMacroTarget>()

/** Publishes a pane's macro target and returns an identity-scoped cleanup. */
export function registerPaneMacroTarget(
  ptyId: string,
  target: PaneMacroTarget,
): () => void {
  return targets.register(ptyId, target)
}

export function paneMacroTargetFor(ptyId: string): PaneMacroTarget | null {
  return targets.read(ptyId) ?? null
}

export function usePaneMacroTarget(ptyId: string): PaneMacroTarget | null {
  targets.useVersion()
  return paneMacroTargetFor(ptyId)
}

/** Test-only: forget every registration between cases. */
export function resetPaneMacroTargets(): void {
  targets.reset()
}
