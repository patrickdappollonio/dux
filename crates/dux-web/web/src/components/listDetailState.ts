import { useState } from "react"

// State that starts over whenever `session` changes: the editor is reseeded in
// place when its draft is reloaded, with the modal around it staying open.
export function useSessionState<T>(
  session: string,
  init: () => T,
): [T, (next: T | ((prev: T) => T)) => void] {
  const [held, setHeld] = useState(() => ({ session, value: init() }))
  let now = held
  if (held.session !== session) {
    now = { session, value: init() }
    setHeld(now)
  }
  return [
    now.value,
    (next) =>
      setHeld((prev) => ({
        session: prev.session,
        value: typeof next === "function" ? (next as (prev: T) => T)(prev.value) : next,
      })),
  ]
}

// Prefixed string id for dnd-kit so a numeric key of 0 is never falsy.
export function listDetailDragId(key: string | number): string {
  return `item-${key}`
}
