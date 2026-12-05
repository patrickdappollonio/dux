// In-memory per-root draft cache and `beforeunload` guard; kept at module scope
// instead of the store so keystrokes do not re-render every store subscriber.

import type { TabBuffer } from "./editorBuffers"

const cache = new Map<string, Map<string, TabBuffer>>()

// Returns a fresh Map copy; drops `loading` buffers whose in-flight resolver
// died on unmount (otherwise `shouldSkipFileLoad` would stall on a spinner).
export function loadRootDrafts(rootKey: string): Map<string, TabBuffer> {
  const entry = cache.get(rootKey)
  const restored = new Map<string, TabBuffer>()
  if (!entry) return restored
  for (const [tabId, buffer] of entry) {
    if (buffer.loading) continue
    // An asked-for read (a reopen, a reload) died with the component too, so
    // the buffer it held read-only for that read is given its typing back.
    restored.set(tabId, buffer.readingLock ? { ...buffer, readingLock: null } : buffer)
  }
  return restored
}

// Snapshot the root's buffers into the cache. Copied rather than referenced, so
// the cache is immune to later state mutations.
export function storeRootDrafts(
  rootKey: string,
  buffers: ReadonlyMap<string, TabBuffer>,
): void {
  cache.set(rootKey, new Map(buffers))
}

// Called by `setEditorTabsFor` so closed tabs drop drafts even when `EditorBody` is unmounted.
export function pruneRootDrafts(
  rootKey: string,
  liveTabIds: ReadonlySet<string>,
): void {
  const entry = cache.get(rootKey)
  if (!entry) return
  for (const tabId of [...entry.keys()]) {
    if (!liveTabIds.has(tabId)) entry.delete(tabId)
  }
  if (entry.size === 0) cache.delete(rootKey)
}

export function clearRootDrafts(rootKey: string): void {
  cache.delete(rootKey)
}

// Armed whenever any session has a dirty tab in the store (even with the editor
// closed); `disarmBeforeUnloadGuard` bypasses it for silent restart reloads.

let armedHandler: ((event: BeforeUnloadEvent) => void) | null = null

function beforeUnloadHandler(event: BeforeUnloadEvent): void {
  // Both channels on purpose: preventDefault is the standard, returnValue the
  // legacy one some browsers still require for the leave prompt to show.
  event.preventDefault()
  event.returnValue = ""
}

// Idempotent so store writes can call it freely; skips registration unless
// `window` supports both `addEventListener` and `removeEventListener`.
export function syncBeforeUnloadGuard(anyDirty: boolean): void {
  if (
    typeof window === "undefined" ||
    typeof window.addEventListener !== "function" ||
    typeof window.removeEventListener !== "function"
  ) {
    return
  }
  if (anyDirty && armedHandler === null) {
    armedHandler = beforeUnloadHandler
    window.addEventListener("beforeunload", armedHandler)
  } else if (!anyDirty && armedHandler !== null) {
    window.removeEventListener("beforeunload", armedHandler)
    armedHandler = null
  }
}

// Called by `reloadPage()` so silent restart reloads bypass the leave prompt.
export function disarmBeforeUnloadGuard(): void {
  syncBeforeUnloadGuard(false)
}
