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

/** Told whenever what the flap shows may have moved, and whether the saved choice
 * is now to fold it: also when a fold is asked for while the flap is held shown. */
type FlapListener = (folds: boolean) => void

const listeners = new Set<FlapListener>()

// Holds that keep the flap shown on this page whatever the saved choice says.
let shownHolds = 0

function notify(folds: boolean): void {
  changedAt = performance.now()
  for (const listener of listeners) listener(folds)
}

function change(next: boolean): void {
  current = next
  notify(next)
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

/** What the flap shows on this page: folded by the saved choice, unless held shown. */
export function readFlapFolded(): boolean {
  return readFlapHidden() && shownHolds === 0
}

/** Keeps the flap shown on this page, with the saved choice and every other tab
 * left as they are, until the returned function is called (once is enough). */
export function holdFlapShown(): () => void {
  shownHolds += 1
  notify(false)
  let released = false
  return () => {
    if (released) return
    released = true
    shownHolds -= 1
    notify(false)
  }
}

/** When the flap last moved, on the `performance.now()` clock. */
export function flapHiddenChangedAt(): number {
  return changedAt
}

export function resetFlapHiddenForTests(): void {
  current = null
  changedAt = Number.NEGATIVE_INFINITY
  shownHolds = 0
}

export function setFlapHidden(next: boolean): void {
  try {
    storage()?.setItem(FLAP_HIDDEN_KEY, next ? "1" : "0")
  } catch {
    // Not kept across a reload; this page still follows the press.
  }
  if (next !== readFlapHidden()) change(next)
  // A press on a flap held shown is a fold the saved choice already holds.
  else if (next && shownHolds > 0) notify(true)
}

function onStorage(ev: StorageEvent): void {
  // A `clear()` in another tab arrives with no key.
  if (ev.key !== FLAP_HIDDEN_KEY && ev.key !== null) return
  const next = parse(ev.newValue)
  if (next !== readFlapHidden()) change(next)
}

// Listened to for the life of the page rather than per subscriber, so a pane
// mounted after another tab's press still opens on that press.
if (typeof window !== "undefined") window.addEventListener("storage", onStorage)

export function subscribeFlapHidden(listener: FlapListener): () => void {
  listeners.add(listener)
  return () => listeners.delete(listener)
}
