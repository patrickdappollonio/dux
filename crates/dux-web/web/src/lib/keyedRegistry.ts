import { useSyncExternalStore } from "react"

// Per-key external store for mounted panes to publish state that outside chrome reads by id.

/// What one registry offers. `T` is stored by identity, never compared by
/// value, which is why a caller publishing a primitive has to box it.
export interface KeyedRegistry<T> {
  /** Publishes `value` under `key` (last write wins) and returns a cleanup that deletes only
   * if `value` is still installed, guarding against late React effect cleanups. */
  register: (key: string, value: T) => () => void
  read: (key: string) => T | undefined
  values: () => IterableIterator<T>
  subscribe: (listener: () => void) => () => void
  /** Subscribes a React component to all changes; the caller reads keys afterwards. */
  useVersion: () => void
  /** Test-only: clears all registrations. */
  reset: () => void
}

export function createKeyedRegistry<T>(): KeyedRegistry<T> {
  const entries = new Map<string, T>()
  const listeners = new Set<() => void>()
  // Monotonic snapshot for useSyncExternalStore, since the Map's own reference never changes.
  let version = 0

  function publish(): void {
    version++
    for (const listener of listeners) listener()
  }

  function subscribe(listener: () => void): () => void {
    listeners.add(listener)
    return () => void listeners.delete(listener)
  }

  function snapshot(): number {
    return version
  }

  return {
    register(key, value) {
      entries.set(key, value)
      publish()
      return () => {
        if (entries.get(key) !== value) return
        entries.delete(key)
        publish()
      }
    },
    read: (key) => entries.get(key),
    values: () => entries.values(),
    subscribe,
    useVersion() {
      useSyncExternalStore(subscribe, snapshot, snapshot)
    },
    reset() {
      entries.clear()
      publish()
    },
  }
}
