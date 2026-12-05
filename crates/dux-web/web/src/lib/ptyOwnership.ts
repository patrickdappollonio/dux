// Client half of the server's `PtySizeOwners` model: one owner drives a PTY's size and input,
// and handovers arrive as `pty.owner` broadcasts carrying the claimer's connection id.

/** True when the tab is visible (or when `document` is absent, defaulting to foreground). */
export function isForeground(): boolean {
  return typeof document === "undefined"
    ? true
    : document.visibilityState === "visible"
}

/** `connected` handshake owner: a connection id, `null` (unowned), or `undefined` (older server omitted the key). */
export type HandshakeOwner = string | null | undefined

/** Seeds ownership from `connected`; `takeoverArmed` outranks everything (the claim rides the
 * first resize), and a stale handshake defers because `connected` and `pty.owner` are unordered. */
export function seedVerdictFromConnected(input: {
  owner: HandshakeOwner
  myConnId: string
  foreground: boolean
  takeoverArmed: boolean
  /** Handshake `owner_epoch`; absent on older servers. */
  handshakeEpoch?: number
  /** Highest `pty.owner` epoch already applied for this pty. */
  appliedEpoch?: number
  /** Existing ownership verdict kept when the handshake is superseded. */
  priorVerdict?: boolean
}): boolean {
  if (input.takeoverArmed) return true
  if (handshakeSuperseded(input.handshakeEpoch, input.appliedEpoch)) {
    return input.priorVerdict ?? false
  }
  if (input.owner === undefined) return input.foreground
  if (input.owner === null) return input.foreground
  return input.owner === input.myConnId
}

/** Seeds the take-over card's device label from `connected` (attaching watchers receive no
 * `pty.owner` broadcast); mirrors `seedVerdictFromConnected`'s precedence. */
export function seedDeviceFromConnected(input: {
  mine: boolean
  superseded: boolean
  owner: HandshakeOwner
  ownerDevice: string | undefined
  priorDevice: string | null
}): string | null {
  if (input.mine) return null
  if (input.superseded) return input.priorDevice
  if (typeof input.owner !== "string") return null
  return input.ownerDevice ?? null
}

export function handshakeSuperseded(
  handshakeEpoch: number | undefined,
  appliedEpoch: number | undefined,
): boolean {
  return (
    typeof handshakeEpoch === "number" &&
    typeof appliedEpoch === "number" &&
    appliedEpoch > handshakeEpoch
  )
}

export function isOwnerAfterHandover(
  eventOwnerId: string | undefined,
  myConnId: string | null,
): boolean {
  return myConnId !== null && eventOwnerId === myConnId
}

// Leaf-module fan-out from `/ws/events` to mounted terminal views so views do not import the store.
type PtyOwnerListener = (
  ptyId: string,
  ownerId: string | undefined,
  device?: string,
) => void
const ptyOwnerListeners = new Set<PtyOwnerListener>()

export function onPtyOwner(cb: PtyOwnerListener): () => void {
  ptyOwnerListeners.add(cb)
  return () => {
    ptyOwnerListeners.delete(cb)
  }
}

// Highest applied `pty.owner` epoch per pty: the server broadcasts after releasing its
// owners lock, so epoch order (not arrival order) is authoritative.
const lastEpochByPty = new Map<string, number>()

/** Clears epoch high-water marks on events reconnect because a server restart resets its
 * counter to zero; state that persists across drops lives in `serverRun.ts`. */
export function resetPtyOwnerEpochs(): void {
  lastEpochByPty.clear()
}

export function appliedPtyOwnerEpoch(ptyId: string): number | undefined {
  return lastEpochByPty.get(ptyId)
}

export function notifyPtyOwner(
  ptyId: string,
  ownerId: string | undefined,
  epoch?: number,
  device?: string,
): void {
  // Epochless handovers (older servers) bypass dedup and are not recorded,
  // degrading to last-arrival order.
  if (typeof epoch === "number") {
    const last = lastEpochByPty.get(ptyId)
    if (last !== undefined && epoch <= last) return
    lastEpochByPty.set(ptyId, epoch)
  }
  // Snapshot so a listener unsubscribing during dispatch does not perturb iteration.
  for (const cb of [...ptyOwnerListeners]) cb(ptyId, ownerId, device)
}

// Page-wide map of PTY connection ids held by this page to their server run stamp:
// a row's tabs and terminals share ownership, so a pane may succeed a sibling pane's ghost.
const heldConnIds = new Map<string, number>()

export function rememberHeldConnId(id: string, runStamp: number): void {
  heldConnIds.set(id, runStamp)
}

export function heldConnIdStamp(id: string): number | undefined {
  return heldConnIds.get(id)
}

/** Clears held ids on server restart, which resets server-minted connection ids to zero. */
export function forgetHeldConnIds(): void {
  heldConnIds.clear()
}
