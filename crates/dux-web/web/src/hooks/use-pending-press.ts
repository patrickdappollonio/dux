import { useRef, useState } from "react"

/** A button's wait for dux: `press(action)` runs `action` unless the one it
 * ran last is still out, and `pending` is true until that one settles. */
export function usePendingPress() {
  const [pending, setPending] = useState(false)
  // Set on the press itself, so a second press before the next render runs nothing.
  const out = useRef(false)

  function press(action: () => Promise<unknown> | void) {
    if (out.current) return
    out.current = true
    setPending(true)
    void Promise.resolve(action()).finally(() => {
      out.current = false
      setPending(false)
    })
  }

  return { pending, press }
}
