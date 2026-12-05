import * as React from "react"

import {
  readTypingSurface,
  subscribeTypingSurface,
  type TypingSurface,
} from "@/lib/typingSurface"

/** Subscribes to the device-local typing-surface override, or `null` when unset
 *  (including on the server snapshot) so callers fall back to pointer capability. */
export function useTypingSurface(): TypingSurface | null {
  return React.useSyncExternalStore(
    subscribeTypingSurface,
    readTypingSurface,
    () => null,
  )
}

