import { useState } from "react"

/** Tracks modal mount lifetime until close animation finishes (`onClosed`),
 * incrementing `epoch` on each open to remount stateful content cleanly. */
export function useModalLifetime(open: boolean): {
  mounted: boolean
  epoch: number
  onClosed: () => void
} {
  const [epoch, setEpoch] = useState(0)
  const [was, setWas] = useState(open)
  const [mounted, setMounted] = useState(open)
  if (open !== was) {
    setWas(open)
    if (open) {
      setEpoch(epoch + 1)
      setMounted(true)
    }
  }
  return {
    mounted,
    epoch,
    // A close that a new open overtook ends nothing.
    onClosed: () => setMounted((now) => now && open),
  }
}

/** Returns `value` while `open`, freezing the last open value while closing.
 * Callers must pass a referentially stable `value` (compared with `Object.is`). */
export function useHeldWhileClosed<T>(open: boolean, value: T): T {
  const [held, setHeld] = useState(value)
  if (open && !Object.is(held, value)) setHeld(value)
  return open ? value : held
}
