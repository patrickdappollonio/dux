// Transient per-device typing-surface override in `localStorage` (separate from `ui.compose_bar`).
// Exposed via `useSyncExternalStore`; snapshots read storage directly so cross-tab writes reflect without cache invalidation.

export const TYPING_SURFACE_KEY = "dux:typing-surface"

/** Device-local typing mode: `"compose"` (message box) or `"direct"` (terminal input). */
export type TypingSurface = "compose" | "direct"

// Degrades to null when localStorage is unavailable or throws (e.g. private mode).
function storage(): Storage | null {
  try {
    return typeof localStorage === "undefined" ? null : localStorage
  } catch {
    return null
  }
}

// In-memory fallback used for the page lifetime when storage refuses writes.
let fallback: TypingSurface | null = null

const listeners = new Set<() => void>()

/** Reads the device-local choice, falling back to in-memory state on missing
 * or unrecognized stored values (needed when storage allows reads but blocks writes). */
export function readTypingSurface(): TypingSurface | null {
  let raw: string | null
  try {
    raw = storage()?.getItem(TYPING_SURFACE_KEY) ?? null
  } catch {
    return fallback
  }
  if (raw === "compose" || raw === "direct") return raw
  return fallback
}

/** Write the choice (or `null` to hand the decision back to the pointer). */
export function setTypingSurface(next: TypingSurface | null): void {
  fallback = next
  try {
    const store = storage()
    if (!store) return
    if (next === null) store.removeItem(TYPING_SURFACE_KEY)
    else store.setItem(TYPING_SURFACE_KEY, next)
  } catch {
    // Storage refused; the in-memory fallback above still carries the choice.
  } finally {
    for (const listener of listeners) listener()
  }
}

/** Shared entry point for UI controls that flip the typing surface. */
export function switchTypingSurface(next: TypingSurface): void {
  setTypingSurface(next)
}

export function subscribeTypingSurface(listener: () => void): () => void {
  listeners.add(listener)
  return () => listeners.delete(listener)
}
