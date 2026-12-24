// Per-device phone action-flap state cached in memory from localStorage on first read.
// Cross-tab updates apply only when a `storage` event fires, not on subsequent reads.

export const FLAP_HIDDEN_KEY = "dux:phone-flap-hidden"

// Accessing localStorage can throw (e.g. Safari private mode); fall back to in-memory state.
function storage(): Storage | null {
  try {
    return typeof localStorage === "undefined" ? null : localStorage
  } catch {
    return null
  }
}

function parse(raw: string | null): boolean {
  return raw === "1"
}

let current: boolean | null = null
let changedAt = Number.NEGATIVE_INFINITY

/** Told of each change, and whether it was made on this page rather than in another tab. */
type FlapListener = (here: boolean) => void

const listeners = new Set<FlapListener>()

function change(next: boolean, here: boolean): void {
  current = next
  changedAt = performance.now()
  for (const listener of listeners) listener(here)
}

export function readFlapHidden(): boolean {
  if (current === null) {
    try {
      current = parse(storage()?.getItem(FLAP_HIDDEN_KEY) ?? null)
    } catch {
      current = false
    }
  }
  return current
}

/** When the choice last moved, on the `performance.now()` clock. */
export function flapHiddenChangedAt(): number {
  return changedAt
}

export function resetFlapHiddenForTests(): void {
  current = null
  changedAt = Number.NEGATIVE_INFINITY
}

export function setFlapHidden(next: boolean): void {
  try {
    storage()?.setItem(FLAP_HIDDEN_KEY, next ? "1" : "0")
  } catch {
    // Not kept across a reload; this page still follows the press.
  }
  if (next !== readFlapHidden()) change(next, true)
}

function onStorage(ev: StorageEvent): void {
  // A `clear()` in another tab arrives with no key.
  if (ev.key !== FLAP_HIDDEN_KEY && ev.key !== null) return
  const next = parse(ev.newValue)
  if (next !== readFlapHidden()) change(next, false)
}

// Listened to for the life of the page rather than per subscriber, so a pane
// mounted after another tab's press still opens on that press.
if (typeof window !== "undefined") window.addEventListener("storage", onStorage)

export function subscribeFlapHidden(listener: FlapListener): () => void {
  listeners.add(listener)
  return () => listeners.delete(listener)
}
