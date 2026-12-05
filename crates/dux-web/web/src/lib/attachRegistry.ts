import { createKeyedRegistry } from "./keyedRegistry"

// Registry of file-attach handlers keyed by PTY id so row menus borrow a mounted owner pane's gated upload path.
// Only live owner panes register; viewers and dormant tabs stay absent.

type AttachFn = () => void

const capabilities = createKeyedRegistry<AttachFn>()

/** Register an attach handler for `ptyId` (last write wins) and return its cleanup.
 *  The cleanup removes the entry only if it is still the handler installed by this call. */
export function registerAttachCapability(
  ptyId: string,
  attach: AttachFn,
): () => void {
  return capabilities.register(ptyId, attach)
}

/** The capability for one PTY id, or null when no mounted owner pane has it. */
export function attachCapabilityFor(ptyId: string): AttachFn | null {
  return capabilities.read(ptyId) ?? null
}

/** Returns the first registered attach handler matching `ptyIds`, or null. */
export function useAttachCapability(ptyIds: string[]): AttachFn | null {
  capabilities.useVersion()
  for (const id of ptyIds) {
    const attach = capabilities.read(id)
    if (attach) return attach
  }
  return null
}

/** Test-only: forget every registration between cases. */
export function resetAttachCapabilities(): void {
  capabilities.reset()
}
