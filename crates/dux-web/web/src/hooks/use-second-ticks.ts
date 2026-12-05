import { useEffect, useState } from "react"

/** Triggers a 1 Hz re-render while `active` so relative timestamps advance. */
export function useSecondTicks(active: boolean): void {
  const [, setTicks] = useState(0)
  useEffect(() => {
    if (!active) return
    const timer = setInterval(() => setTicks((n) => n + 1), 1000)
    return () => clearInterval(timer)
  }, [active])
}
