// Navigation API + History stub for jsdom modal-Back tests; install before importing the store.
// `{ traversal: "later" }` defers traversals to a task with `navigation.transition` active during popstate.

interface Entry {
  url: string
  state: unknown
  key: string
}

export interface BrowserHistory {
  back(): void
  forward(): void
  go(delta: number): void
  readonly length: number
  readonly index: number
  states(): unknown[]
}

export function installBrowserHistory(
  options: { traversal?: "now" | "later" } = {},
): BrowserHistory {
  const later = options.traversal === "later"
  let nextKey = 0
  const mint = () => `k${++nextKey}`
  let entries: Entry[] = [{ url: "/", state: null, key: mint() }]
  let index = 0

  const popstate = () => {
    window.dispatchEvent(new PopStateEvent("popstate", { state: entries[index].state }))
  }
  const land = (target: number) => {
    if (target < 0 || target >= entries.length || target === index) return
    index = target
    popstate()
  }

  const traverse = (move: () => void): Promise<void> => {
    if (!later) {
      move()
      return Promise.resolve()
    }
    let done = () => {}
    const finished = new Promise<void>((resolve) => {
      done = resolve
    })
    navigation.transition = { finished }
    setTimeout(() => {
      move()
      navigation.transition = null
      done()
    }, 0)
    return finished
  }

  const history = {
    get state() {
      return entries[index].state
    },
    get length() {
      return entries.length
    },
    pushState(state: unknown, _title: string, url?: string) {
      entries = entries.slice(0, index + 1)
      entries.push({ url: String(url ?? entries[index].url), state, key: mint() })
      index = entries.length - 1
    },
    replaceState(state: unknown, _title: string, url?: string) {
      entries[index] = { ...entries[index], url: String(url ?? entries[index].url), state }
    },
    back: () => void traverse(() => land(index - 1)),
    forward: () => void traverse(() => land(index + 1)),
    go: (delta: number) => void traverse(() => land(index + delta)),
  }

  const navigation = {
    transition: null as { finished: Promise<void> } | null,
    get currentEntry() {
      return { key: entries[index].key, index, url: entries[index].url }
    },
    entries() {
      return entries.map((entry, i) => ({ key: entry.key, index: i, url: entry.url }))
    },
    traverseTo(key: string) {
      const target = entries.findIndex((entry) => entry.key === key)
      if (target < 0) {
        const refused = Promise.reject(new Error("InvalidStateError"))
        refused.catch(() => {})
        return { committed: refused, finished: refused }
      }
      const committed = traverse(() => land(entries.findIndex((entry) => entry.key === key)))
      return { committed, finished: committed }
    },
  }

  Object.defineProperty(globalThis, "history", { value: history, configurable: true, writable: true })
  Object.defineProperty(window, "navigation", { value: navigation, configurable: true })

  return {
    back: history.back,
    forward: history.forward,
    go: history.go,
    get length() {
      return entries.length
    },
    get index() {
      return index
    },
    states: () => entries.map((entry) => entry.state),
  }
}
