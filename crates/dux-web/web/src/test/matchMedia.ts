// jsdom `window.matchMedia` stub with live subscriber notifications (jsdom ships
// no `matchMedia`, so tests exercising `useIsCoarsePointer` install this).

type Listener = () => void

export interface MatchMediaStub {
  /** Change what a query matches and notify subscribers of that query. */
  set(query: string, matches: boolean): void
  /** Remove the stub, restoring whatever was there before. */
  restore(): void
  /** How many listeners are currently attached (pins cleanup on unmount). */
  listenerCount(): number
}

/** Installs a `window.matchMedia` stub seeded with `initial` (unlisted queries return `false`). */
export function stubMatchMedia(
  initial: Record<string, boolean> = {}
): MatchMediaStub {
  const state = new Map(Object.entries(initial))
  const listeners = new Map<string, Set<Listener>>()
  const previous = Object.getOwnPropertyDescriptor(window, "matchMedia")

  const impl = (query: string) => {
    const set = listeners.get(query) ?? new Set<Listener>()
    listeners.set(query, set)
    return {
      get matches() {
        return state.get(query) ?? false
      },
      media: query,
      addEventListener: (_: string, cb: Listener) => set.add(cb),
      removeEventListener: (_: string, cb: Listener) => set.delete(cb),
    } as unknown as MediaQueryList
  }

  Object.defineProperty(window, "matchMedia", {
    value: impl,
    configurable: true,
    writable: true,
  })

  return {
    set(query, matches) {
      state.set(query, matches)
      for (const cb of listeners.get(query) ?? []) cb()
    },
    restore() {
      if (previous) Object.defineProperty(window, "matchMedia", previous)
      else delete (window as { matchMedia?: unknown }).matchMedia
      listeners.clear()
    },
    listenerCount() {
      let n = 0
      for (const set of listeners.values()) n += set.size
      return n
    },
  }
}

export const COARSE_POINTER_QUERY = "(pointer: coarse)"

export function stubCoarsePointer(coarse = true): MatchMediaStub {
  return stubMatchMedia({ [COARSE_POINTER_QUERY]: coarse })
}
