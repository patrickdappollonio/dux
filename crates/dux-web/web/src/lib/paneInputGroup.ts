import { createKeyedRegistry } from "./keyedRegistry"

// Per-pty registry of input-group menu gates, published only by the input-owning pane
// so mounted viewers cannot shadow owners and companion terminals key under their own id.

/** Input-group menu gates for one pane; "Attach a file…" lives in `attachRegistry` under the same pty id. */
export interface PaneInputGroupGates {
  /** Present only when `compose_bar` is `auto`. */
  surfaceSwitch: boolean
  /** Whether the compose box is currently active (sets the switch direction). */
  composeSurface: boolean
  /** Offered as a menu row on desktop and an action-cluster button on mobile. */
  keysToggle: boolean
}

export function keysToggleLabel(visible: boolean): string {
  return visible ? "Hide terminal keys" : "Show terminal keys"
}

const groups = createKeyedRegistry<PaneInputGroupGates>()

/** Publishes a pane's gates and returns an identity-scoped cleanup so a late unmount cannot clear a successor. */
export function registerPaneInputGroup(
  ptyId: string,
  gates: PaneInputGroupGates,
): () => void {
  return groups.register(ptyId, gates)
}

/** Subscribes to the first published group in `ptyIds`, matching `useAttachCapability`'s scan order. */
export function usePaneInputGroup(ptyIds: string[]): PaneInputGroupGates | null {
  groups.useVersion()
  return paneInputGroupFor(ptyIds)
}

export function paneInputGroupFor(
  ptyIds: string[],
): PaneInputGroupGates | null {
  for (const id of ptyIds) {
    const gates = groups.read(id)
    if (gates) return gates
  }
  return null
}

/** Test-only: forget every registration between cases. */
export function resetPaneInputGroups(): void {
  groups.reset()
}
