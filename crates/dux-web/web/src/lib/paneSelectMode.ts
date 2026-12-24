import { createKeyedRegistry } from "./keyedRegistry"

// Per-pty registry of the touch select-text mode, published by a mounted pane
// while it can offer the mode, for the pane's menu and action cluster.

/** One pane's select-text mode: whether it is on, and the ways in and out. */
export interface PaneSelectMode {
  active: boolean
  enter: () => void
  /** Keeps the selection as it stands at the press on Copy, for the click that follows. */
  pressCopy: () => void
  /** Copies the selection kept at the press when `pressed` (this activation is
   * that press's click), else the current one, then leaves the mode. */
  copy: (pressed: boolean) => void
  done: () => void
}

const modes = createKeyedRegistry<PaneSelectMode>()

/** Publishes a pane's mode and returns an identity-scoped cleanup. */
export function registerPaneSelectMode(ptyId: string, mode: PaneSelectMode): () => void {
  return modes.register(ptyId, mode)
}

/** Subscribes to the first published mode in `ptyIds`, in the order the menu
 * reads the input group. */
export function usePaneSelectMode(ptyIds: string[]): PaneSelectMode | null {
  modes.useVersion()
  for (const id of ptyIds) {
    const mode = modes.read(id)
    if (mode) return mode
  }
  return null
}

/** Whether the hardware reports a touch screen, whatever the primary pointer. */
export function hasTouchPoints(): boolean {
  return typeof navigator !== "undefined" && (navigator.maxTouchPoints ?? 0) > 0
}

/** Test-only: forget every registration between cases. */
export function resetPaneSelectModes(): void {
  modes.reset()
}
