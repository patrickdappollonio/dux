import { lazy } from "react"

// Defers loading xterm until a terminal opens; sharing this wrapper keeps one
// component identity across render sites.
export const LazyTerminalPane = lazy(() =>
  import("@/components/TerminalPane").then((m) => ({ default: m.TerminalPane })),
)

export const LazyTerminalStack = lazy(() =>
  import("@/components/TerminalPane").then((m) => ({ default: m.TerminalStack })),
)
