import * as React from "react"

import { readFlapFolded, subscribeFlapHidden } from "@/lib/flapHidden"

/** The device's flap show/hide choice, as this page shows it, live across every mounted screen. */
export function useFlapHidden(): boolean {
  return React.useSyncExternalStore(subscribeFlapHidden, readFlapFolded, () => false)
}
