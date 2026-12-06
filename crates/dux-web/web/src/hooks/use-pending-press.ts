import { useState } from "react"

/** A button's wait for dux, kept per thing it is pressed for: `press(action)`
 * runs `action` for `owner`, and `pending` is true while one is out for the
 * `owner` the button shows now, so a button that moved on to another one is at
 * rest. A loading button takes no press, so each owner has one out at a time. */
export function usePendingPress(owner: string) {
  const [out, setOut] = useState<ReadonlySet<string>>(() => new Set())

  function press(action: () => Promise<unknown> | void) {
    const pressedFor = owner
    setOut((current) => new Set(current).add(pressedFor))
    void Promise.resolve(action()).finally(() => {
      setOut((current) => {
        const next = new Set(current)
        next.delete(pressedFor)
        return next
      })
    })
  }

  return { pending: out.has(owner), press }
}
